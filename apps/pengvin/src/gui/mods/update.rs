//! Updates on the Mods page: PengVIn's build of one of its own mods whose source declares a later
//! version than the build carries, and a mod from the catalog that the catalog has a later build
//! of. Updating builds or installs it again where it is: its switch and its data stay, and one
//! that fails leaves the one there as it was.
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use pengvin_gui::ModEntry;
use pengvin_gui::locale::{self, en};

use super::library::Entry;
use super::offer::Refusals;
use super::super::{said, worded};
use super::{Activity, App, Shelf, post, s};
use crate::mod_browser::{self, CatalogSnapshot, ModStatus};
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

/// The updates of every mod that has one, while they run in turn.
pub(super) struct Queue {
    /// Set to end after the update that is running.
    stop: Arc<AtomicBool>,
    /// The mod that is updating, and its place among them.
    name: String,
    at: usize,
    total: usize,
}

impl Queue {
    pub(super) fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }

    fn says(&self) -> String {
        if self.stop.load(Ordering::Relaxed) {
            said(en("Stopping after {mod}…"), &[("mod", &self.name)])
        } else {
            let (at, total) = (self.at.to_string(), self.total.to_string());
            said(en("Updating {mod} ({at} of {total})…"), &[("mod", &self.name), ("at", &at), ("total", &total)])
        }
    }
}

/// One mod to update, by the title its row has.
struct Step {
    name: String,
    via: Via,
}

/// What came of a queue: how many mods are at their update, the ones that failed and why, and how
/// many it stopped before.
#[derive(Debug, Default, PartialEq)]
struct Outcome {
    updated: usize,
    failed: Vec<(String, String)>,
    left: usize,
}

impl Outcome {
    fn says(&self) -> String {
        let mods = |n: usize| if n == 1 { said(en("1 mod"), &[]) } else { said(en("{count} mods"), &[("count", &n.to_string())]) };
        let mut parts = Vec::new();
        if self.updated > 0 || self.failed.is_empty() {
            parts.push(said(en("Updated {mods}."), &[("mods", &mods(self.updated))]));
        }
        if self.left > 0 {
            parts.push(said(en("Stopped before {mods}."), &[("mods", &mods(self.left))]));
        }
        parts.extend(self.failed.iter().map(|(name, why)| said(en("{mod} did not update: {why}"), &[("mod", name), ("why", why)])));
        parts.join(" ")
    }
}

/// Runs `update` on each of `steps` in turn until `stop` is set, past the ones that fail. One that
/// `outstanding` says has nothing left to update counts as updated: it was, with a mod that needs it.
fn run_in_turn(
    steps: &[Step],
    stop: &AtomicBool,
    outstanding: impl Fn(&Via) -> bool,
    mut update: impl FnMut(usize, &Step) -> Result<(), String>,
) -> Outcome {
    let mut outcome = Outcome::default();
    for (index, step) in steps.iter().enumerate() {
        if stop.load(Ordering::Relaxed) {
            outcome.left = steps.len() - index;
            break;
        }
        if !outstanding(&step.via) {
            outcome.updated += 1;
            continue;
        }
        match update(index, step) {
            Ok(()) => outcome.updated += 1,
            Err(why) => outcome.failed.push((step.name.clone(), why)),
        }
    }
    outcome
}

/// Whether the mods folder `root` still lacks the update `via` brings. Only a catalog mod can get
/// its update with another's, as something that one needs.
fn outstanding(via: &Via, snapshot: Option<&CatalogSnapshot>, root: &Path) -> bool {
    let Via::Catalog(key) = via else { return true };
    snapshot
        .and_then(|snapshot| snapshot.catalog.entry(key))
        .is_none_or(|item| matches!(mod_browser::status_of(item, root), ModStatus::UpdateAvailable { .. }))
}

/// Brings the update `via` to the mods folder `root`, telling `progress` what it does.
fn bring(
    via: &Via,
    snapshot: Option<&CatalogSnapshot>,
    root: &Path,
    cancel: &AtomicBool,
    progress: impl FnMut(String),
) -> Result<(), String> {
    let catalog = || snapshot.ok_or_else(|| "The catalog is not loaded.".to_owned());
    match via {
        Via::Build(spec) => mod_builds::build_for_running(spec, root),
        Via::Catalog(key) => mod_browser::update_mod(catalog()?, key, root, cancel, progress).map(drop),
        Via::Kerosene(key) => mod_browser::migrate_old_kerosene(catalog()?, key, root, cancel, progress).map(drop),
    }
    .map_err(|why| format!("{why:#}"))
}

impl Shelf {
    /// The rows that have an update, in the order they are listed, whatever the search hides.
    pub(super) fn updatable(&self) -> impl Iterator<Item = (&ModEntry, &Update)> {
        self.all.iter().filter_map(|row| Some((row, self.updates.iter().find(|update| row.file == update.file)?)))
    }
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
        row.update_from = s(&self.from);
        row.update_to = s(to.unwrap_or_default());
        if row.problem.is_empty() {
            row.caption = s(if to.is_some() { en("Update to {to}") } else { en("Update available") });
        }
        if let Via::Kerosene(_) = self.via {
            row.update = s(en("Switch to the community version of Kerosene and keep your settings."));
            return;
        }
        row.update = s(match to {
            Some(_) if !self.from.is_empty() => en("Updates {from} to {to} and keeps your settings."),
            Some(_) => en("Updates to {to} and keeps your settings."),
            None => en("Gets its newest build and keeps your settings."),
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

    /// Updates every mod that has an update, one after another, when nothing else is running.
    pub(super) fn update_all(&self) {
        let ui = self.mods_ui();
        // While sources are fetched, an install would wait on the build lock behind them.
        if self.state.borrow().activity != Activity::Idle
            || ui.get_busy()
            || ui.get_build_busy()
            || !self.app().get_free()
            || ui.get_browser_loading()
        {
            return;
        }
        let stop = Arc::new(AtomicBool::new(false));
        let (root, snapshot, steps, cancel) = {
            let mut shelf = self.mods.borrow_mut();
            let steps: Vec<Step> =
                shelf.updatable().map(|(row, update)| Step { name: row.title.to_string(), via: update.via.clone() }).collect();
            let (Some(root), Some(first)) = (shelf.root.clone(), steps.first()) else { return };
            shelf.browser.cancel_install.store(true, Ordering::Relaxed);
            shelf.browser.cancel_install = Arc::new(AtomicBool::new(false));
            shelf.queue = Some(Queue { stop: stop.clone(), name: first.name.clone(), at: 1, total: steps.len() });
            (root, shelf.browser.snapshot.clone(), steps, shelf.browser.cancel_install.clone())
        };
        ui.set_build_busy(true);
        ui.set_updating_all(true);
        self.app().set_message(s(""));
        self.app().set_success(s(""));
        self.show_queue();
        self.off_thread(
            false,
            move || {
                let snapshot = snapshot.as_ref();
                run_in_turn(&steps, &stop, |via| outstanding(via, snapshot, &root), |index, step| {
                    let name = step.name.clone();
                    post(move |app| app.queue_reached(index, name));
                    bring(&step.via, snapshot, &root, &cancel, |doing| post(move |app| app.mods_ui().set_browser_status(s(doing))))
                })
            },
            |app, outcome| app.queue_ended(&outcome),
        );
    }

    /// Ends the queue after the update that is running.
    pub(super) fn stop_updates(&self) {
        if let Some(queue) = &self.mods.borrow().queue {
            queue.stop.store(true, Ordering::Relaxed);
            self.mods_ui().set_stopping(true);
        }
        self.show_queue();
    }

    fn queue_reached(&self, index: usize, name: String) {
        if let Some(queue) = &mut self.mods.borrow_mut().queue {
            (queue.at, queue.name) = (index + 1, name);
            self.mods_ui().set_browser_status(s(""));
        }
        self.show_queue();
    }

    fn show_queue(&self) {
        let says = self.mods.borrow().queue.as_ref().map(Queue::says);
        self.mods_ui().set_working(s(says.unwrap_or_default()));
    }

    /// The page says what came of the queue and lists the folder as it is now.
    fn queue_ended(&self, outcome: &Outcome) {
        self.mods.borrow_mut().queue = None;
        let ui = self.mods_ui();
        ui.set_build_busy(false);
        ui.set_updating_all(false);
        ui.set_stopping(false);
        ui.set_browser_status(s(""));
        self.show_queue();
        let says = s(outcome.says());
        if outcome.failed.is_empty() {
            self.app().set_success(says);
        } else {
            self.app().set_message(says);
        }
        self.fill_mods(None);
        self.rescan_browser(None);
    }

    /// Builds `spec` again off the UI thread over its build `file` in the mods folder `root`.
    fn rebuild_mod(&self, spec: &'static Spec, root: PathBuf, file: String, to: String) {
        self.mods_ui().set_build_busy(true);
        self.mods_ui().set_working(s(en("Updating {mod}…")));
        self.mods_ui().set_working_mod(s(spec.name));
        self.app().set_message(s(worded(&self.ui, en("Updating {mod}…"), &[("mod", spec.name)])));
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
                let done = worded(&self.ui, en("{mod} updated to {version}."), &[("mod", spec.name)]);
                self.app().set_success(s(locale::fill(&done, "version", to)));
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
    fn a_queue_goes_on_past_a_failure_and_skips_what_came_with_another() {
        let steps = ["vise", "palmshift", "addon", "menu"].map(|id| Step { name: id.to_owned(), via: Via::Catalog(id.to_owned()) });
        let key = |via: &Via| match via {
            Via::Catalog(key) => key.clone(),
            _ => unreachable!(),
        };
        // (the mod whose update sets the stop, what runs, what comes of it)
        let failed = vec![("vise".to_owned(), "no".to_owned())];
        let cases = [
            (None, vec!["vise", "palmshift", "menu"], Outcome { updated: 3, failed: failed.clone(), left: 0 }),
            (Some("palmshift"), vec!["vise", "palmshift"], Outcome { updated: 1, failed: failed.clone(), left: 2 }),
            (Some("vise"), vec!["vise"], Outcome { updated: 0, failed, left: 3 }),
        ];
        for (stops_at, want_ran, want) in cases {
            let stop = AtomicBool::new(false);
            let ran = std::cell::RefCell::new(Vec::new());
            // Palmshift's update brings the addon's.
            let outstanding = |via: &Via| key(via) != "addon" || !ran.borrow().iter().any(|name| name == "palmshift");

            let outcome = run_in_turn(&steps, &stop, outstanding, |_, step| {
                ran.borrow_mut().push(step.name.clone());
                stop.store(stops_at == Some(step.name.as_str()), Ordering::Relaxed);
                if step.name == "vise" { Err("no".to_owned()) } else { Ok(()) }
            });

            assert_eq!(outcome, want, "stopped at {stops_at:?}");
            assert_eq!(*ran.borrow(), want_ran, "stopped at {stops_at:?}");
        }
    }

    #[test]
    fn a_catalog_mod_is_outstanding_until_the_folder_has_the_catalog_s_version() {
        let json = r#"{"schema": 1, "mods": [{"id": "vise", "name": "VISE", "version": "1.1.0", "library": "libvise.so", "path": "vise"}]}"#;
        let snapshot = CatalogSnapshot::builtin(mod_browser::SourceKind::GtaHub, String::new(), mod_browser::Catalog::parse(json).unwrap());
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        write(&root.join("vise/mod.toml"), "name = 'VISE'\nlibrary = 'libvise.so'\n");
        write(&root.join("vise/libvise.so"), "");
        for (version, want) in [("1.0.0", true), ("1.1.0", false)] {
            let record = mod_browser::InstalledRecord {
                id: "vise".into(),
                version: version.into(),
                commit: String::new(),
                source_tree: String::new(),
                source: mod_browser::SourceKind::GtaHub,
                requires: Vec::new(),
                method: mod_browser::InstallMethod::Source,
                prebuilt_sha256: String::new(),
                assets_sha256: Vec::new(),
                origin: String::new(),
            };
            write(&root.join("vise/.pengvin-browser.json"), serde_json::to_string(&record).unwrap());
            assert_eq!(outstanding(&Via::Catalog("vise".into()), Some(&snapshot), root), want, "{version} in the folder");
        }
    }

    #[test]
    fn update_all_counts_mods_the_search_hides_and_its_end_frees_the_page() {
        use super::super::super::{AppWindow, Preferences, assemble};

        let _surface = pengvin_gui::Offscreen::new(800, 600).expect("offscreen window");
        let home = tempfile::tempdir().unwrap();
        let app = assemble(AppWindow::new().unwrap(), Preferences::fresh(home.path().join("gui.json")), None, None, None);
        let row = |file: &str| ModEntry { file: s(file), title: s(file), ..ModEntry::default() };
        let stop = Arc::new(AtomicBool::new(false));
        {
            let mut shelf = app.mods.borrow_mut();
            shelf.all = vec![row("a/liba.so"), row("b/libb.so"), row("c/libc.so")];
            shelf.updates = ["c/libc.so", "a/liba.so"]
                .map(|file| Update { file: file.into(), from: "1".into(), to: "2".into(), via: Via::Catalog(file[..1].into()) })
                .into();
            shelf.queue = Some(Queue { stop: stop.clone(), name: "a".into(), at: 1, total: 2 });
            let order: Vec<_> = shelf.updatable().map(|(row, _)| row.file.to_string()).collect();
            assert_eq!(order, ["a/liba.so", "c/libc.so"], "in the list's order");
        }
        let ui = app.mods_ui();
        ui.set_query(s("libb"));
        app.show_mods(None);
        assert_eq!((ui.get_items().row_count(), ui.get_update_count()), (1, 2));

        ui.set_build_busy(true);
        ui.set_updating_all(true);
        app.stop_updates();
        assert!(stop.load(Ordering::Relaxed) && ui.get_stopping());

        app.queue_ended(&Outcome { updated: 1, failed: vec![("c".into(), "no".into())], left: 0 });
        assert!(!ui.get_build_busy() && !ui.get_updating_all() && !ui.get_stopping());
        assert!(ui.get_working().is_empty());
        assert!(!app.app().get_message().is_empty() && app.app().get_success().is_empty(), "a failure is a problem, not a success");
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
                assert_eq!((marked.caption.as_str(), marked.update_to.as_str()), ("Update to {to}", "0.14.1-alpha"));

                assert!(marked.update.contains("community"), "{}", marked.update);
            }
        }
    }
}
