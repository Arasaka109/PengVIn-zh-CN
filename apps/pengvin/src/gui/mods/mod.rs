//! The Mods page: the libraries and plug-ins in the folder `title.mods` names, as the
//! title's loader will see them, and the mods PengVIn carries itself, switched in that same
//! folder. Files are inspected and renamed here, never loaded.
mod assets;
mod builtin;
mod kerosene;
mod library;
mod readme;
#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, UNIX_EPOCH};

use pengvin_gui::slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use pengvin_gui::{ModEntry, Mods};
use pengvin_loader::mods::BuiltinMod;

use super::{Activity, App, open, post, s, view};
use crate::settings::Settings;

/// What the page lists: every entry of the last read, before the search narrows it.
#[derive(Default)]
pub(super) struct Shelf {
    root: Option<PathBuf>,
    /// The folder the install fills: `title.mods` while the config names no other.
    fallback: PathBuf,
    /// The folder's, then the built-in ones.
    all: Vec<ModEntry>,
    /// The built-in mods, when fixed here instead of found beside the program at each read.
    located: Option<Vec<BuiltinMod>>,
    /// Whether mods not built can be built (or why not), when fixed here instead of asked of the
    /// program's source at each read.
    source: Option<Result<(), String>>,
    /// Why mods not built can't be built here, as the last read found; `None` when they can.
    build_refused: Option<String>,
    reading: u64,
    reader: Reader,
}

/// What a build started on the Mods page switches on once it is done, in the folder chosen when it started.
enum Built {
    /// The built-in mod with this id, in this folder built-in mods are switched in.
    BuiltIn(&'static str, PathBuf),
    /// This library in this mods folder.
    Library(String, PathBuf),
}

/// What a read of the page found, off the UI thread.
struct Listed {
    listing: Result<library::Listing, String>,
    built_in: Vec<builtin::Found>,
    /// Kerosene is offered to build into the default mods folder.
    offer_kerosene: bool,
    /// Why mods not built can't be built here; `None` when they can.
    build_refused: Option<String>,
}

/// The README on the page.
#[derive(Default)]
struct Reader {
    path: SharedString,
    stamp: Option<readme::Stamp>,
    reading: u64,
}

impl Shelf {
    pub(super) fn new(fallback: PathBuf) -> Self {
        Self { fallback, ..Self::default() }
    }
}

/// The folder the page lists, and whether the config names it: `title.mods`, the default one only
/// once the install made it.
fn listed(asi: Option<&Path>, fallback: &Path) -> Option<(PathBuf, bool)> {
    let folder = asi?;
    if folder == fallback {
        fallback.is_dir().then(|| (folder.to_path_buf(), false))
    } else {
        Some((folder.to_path_buf(), true))
    }
}

impl library::Entry {
    fn row(self) -> ModEntry {
        let stem = Path::new(&self.file)
            .file_name()
            .and_then(|name| name.to_str())
            .map(|name| name.trim_start_matches('_').trim_end_matches(".disabled"))
            .map(|name| Path::new(name).file_stem().and_then(|stem| stem.to_str()).unwrap_or(name))
            .unwrap_or(&self.file)
            .to_owned();
        let byline = [self.meta.author.as_str(), self.meta.version.as_str()]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join("  /  ");
        // A record is a file in the mods folder: a time past SystemTime's range shows nothing.
        let last = self.last.and_then(|last| Some((UNIX_EPOCH.checked_add(Duration::from_secs(last.at))?, last.error)));
        let (last_load, load_error) = match last {
            None => (String::new(), String::new()),
            Some((at, None)) => (format!("Loaded {}", view::ago(at)), String::new()),
            Some((at, Some(why))) => (format!("Failed to load {}", view::ago(at)), why),
        };
        ModEntry {
            title: s(if self.meta.name.is_empty() { stem } else { self.meta.name }),
            label: s(self.label),
            byline: s(byline),
            description: s(self.meta.description),
            problem: s(self.problem),
            file: s(self.file),
            enabled: self.enabled,
            switchable: self.switchable,
            last_load: s(last_load),
            load_error: s(load_error),
            kerosene: self.kerosene.is_some(),
            readme: s(self.readme.and_then(|path| path.into_os_string().into_string().ok()).unwrap_or_default()),
            settings: self.kerosene.map(kerosene::Settings::row).unwrap_or_default(),
            ..ModEntry::default()
        }
    }
}

fn matches(entry: &ModEntry, query: &str) -> bool {
    query.is_empty()
        || [&entry.title, &entry.byline, &entry.label, &entry.file]
            .iter()
            .any(|field| field.to_lowercase().contains(query))
}

impl App {
    fn mods_ui(&self) -> Mods<'_> {
        self.ui.global::<Mods>()
    }

    /// Reads the active profile's settings, unless its config can't be read.
    fn with_settings<R>(&self, read: impl FnOnce(&Settings) -> R) -> Option<R> {
        let state = self.state.borrow();
        let loaded = state.snapshot.as_ref()?.loaded.as_ref().ok()?;
        Some(read(&loaded.resolved.settings))
    }

    /// The folder built-in mods are switched in: `title.mods`, while the config can be read.
    fn built_in_root(&self) -> Option<PathBuf> {
        self.with_settings(|settings| settings.title.mods.as_deref().map(Path::to_path_buf)).flatten()
    }

    fn located(&self) -> Vec<BuiltinMod> {
        self.mods.borrow().located.clone().unwrap_or_else(crate::builtin_mods::locate)
    }

    /// The folder a row keeps its files in: the mods folder for no row.
    fn mod_folder(&self, row: &str) -> Option<PathBuf> {
        match builtin::find(row) {
            Some(built_in) => self.built_in_root().map(|root| builtin::folder(&root, built_in.id)),
            None => self.mods.borrow().root.clone(),
        }
    }

    /// Read the folder again off the UI thread, then keep `select` (a path under the folder) chosen.
    pub(super) fn fill_mods(&self, select: Option<String>) {
        self.read_mods(select, false)
    }

    /// For an offscreen capture: read the folder on this thread, so the frame shows the list.
    pub(super) fn fill_mods_now(&self) {
        self.read_mods(None, true)
    }

    fn read_mods(&self, select: Option<String>, offscreen: bool) {
        // The built-in rows need a config that reads; with `title.mods` off they can't be switched.
        let (listed, built_in_root) = self
            .with_settings(|settings| {
                let asi = settings.title.mods.as_deref();
                (listed(asi, &self.mods.borrow().fallback), asi.map(Path::to_path_buf))
            })
            .unzip();
        let (root, in_profile) = listed.flatten().unzip();
        let in_profile = in_profile.unwrap_or(false);
        let ui = self.mods_ui();
        ui.set_folder(s(root.as_deref().map(|r| r.display().to_string()).unwrap_or_default()));
        ui.set_in_profile(in_profile);
        ui.set_own_folder(self.state.borrow().snapshot.as_ref().is_some_and(|snapshot| snapshot.sets("title.mods")));
        let id = {
            let mut shelf = self.mods.borrow_mut();
            shelf.reading += 1;
            shelf.root = root.clone();
            shelf.reading
        };
        let located = self.mods.borrow().located.clone();
        let fixed_source = self.mods.borrow().source.clone();
        let fallback = self.mods.borrow().fallback.clone();
        let migration = {
            let state = self.state.borrow();
            state.snapshot.as_ref().and_then(|snapshot| {
                let loaded = snapshot.loaded.as_ref().ok()?;
                let resolved = &loaded.resolved;
                Some((
                    resolved.file.clone(),
                    resolved.profile.clone(),
                    resolved.settings.paths.saves.to_path_buf(),
                    resolved.settings.game.is_some(),
                ))
            })
        };
        let read = move || {
            if let Some((config_file, profile, saves_dir, game_configured)) = migration
                && let Some(target_root) = built_in_root.as_ref().and_then(|r| r.as_deref()).or(root.as_deref())
            {
                let prefs = crate::settings::legacy_mod_prefs(&config_file, profile.as_deref());
                crate::builtin_mods::migrate_legacy_setup(
                    target_root,
                    &fallback,
                    &saves_dir,
                    game_configured,
                    &prefs,
                );
            }
            // Off the UI thread: finding the source asks git.
            let source = match fixed_source {
                Some(fixed) => fixed.map(|()| None),
                None => crate::mod_builds::Source::of_running().map(Some).map_err(|why| format!("{why:#}")),
            };
            let build_refused = source.as_ref().err().cloned();
            // Kerosene goes into the default mods folder: offered there until it is in it, by an
            // installed PengVIn.
            let offer_kerosene = root.as_deref() == Some(fallback.as_path())
                && !crate::install::kerosene::present(&fallback)
                && source
                    .ok()
                    .flatten()
                    .zip(crate::mod_builds::spec(crate::mod_builds::KEROSENE))
                    .is_some_and(|(source, spec)| source.builds(spec));
            let listing = root.map_or_else(
                || Ok(library::Listing::default()),
                |root| library::list(&root).map_err(|why| format!("{why:#}")),
            );
            let built_in = built_in_root
                .map(|root| {
                    let located = located.unwrap_or_else(crate::builtin_mods::locate);
                    builtin::read(root.as_deref(), &located, build_refused.as_deref())
                })
                .unwrap_or_default();
            Listed { listing, built_in, offer_kerosene, build_refused }
        };
        if offscreen {
            self.listed_mods(id, read(), select);
            return self.show_readme(true);
        }
        ui.set_busy(true);
        std::thread::spawn(move || {
            let listed = read();
            post(move |app| {
                app.listed_mods(id, listed, select);
                app.show_readme(false);
            });
        });
    }

    fn listed_mods(&self, id: u64, listed: Listed, select: Option<String>) {
        if self.mods.borrow().reading != id {
            return;
        }
        let Listed { listing, built_in, offer_kerosene, build_refused } = listed;
        self.mods.borrow_mut().build_refused = build_refused;
        let ui = self.mods_ui();
        ui.set_busy(false);
        let (entries, problem) = match listing {
            Ok(listing) => (listing.entries, listing.problem),
            Err(why) => (Vec::new(), why),
        };
        // Mods in a folder that has a problem are not started, so there is a choice to make there too.
        let modded = !problem.is_empty()
            || entries.iter().any(|entry| entry.enabled)
            || built_in.iter().any(|entry| entry.enabled);
        ui.set_modded(modded);
        ui.set_problem(s(problem));
        self.mods.borrow_mut().all = entries
            .into_iter()
            .map(library::Entry::row)
            .chain(built_in.into_iter().map(builtin::Found::row))
            .chain(offer_kerosene.then(builtin::kerosene_offer))
            .collect();
        self.show_mods(select);
        self.fill_benchmark_blocker();
    }

    /// Apply the search, the counts and the chosen row to what was last read.
    fn show_mods(&self, select: Option<String>) {
        let ui = self.mods_ui();
        let query = ui.get_query().to_lowercase();
        let shelf = self.mods.borrow();
        let shown: Vec<ModEntry> = shelf.all.iter().filter(|e| matches(e, &query)).cloned().collect();
        ui.set_installed_count(i32::try_from(shelf.all.len()).unwrap_or(i32::MAX));
        ui.set_enabled_count(i32::try_from(shelf.all.iter().filter(|e| e.enabled).count()).unwrap_or(i32::MAX));
        ui.set_no_files(shelf.all.iter().all(|e| e.built_in));
        ui.set_built_in_on(shelf.all.iter().any(|e| e.built_in && e.enabled));
        let wanted = select.unwrap_or_else(|| ui.get_chosen().file.to_string());
        let chosen = shown
            .iter()
            .find(|e| e.file.as_str() == wanted)
            .or_else(|| shown.first())
            .cloned()
            .unwrap_or_default();
        ui.set_chosen(chosen);
        ui.set_items(ModelRc::new(VecModel::from(shown)));
    }

    /// Show the chosen mod's README, read off the UI thread. The one on the page stays as it is, at
    /// the same place, until the file changes.
    fn show_readme(&self, offscreen: bool) {
        let ui = self.mods_ui();
        let chosen = ui.get_chosen();
        if let Some((md, pictures)) = builtin::find(chosen.file.as_str()).and_then(|b| b.readme.map(|md| (md, b.pictures))) {
            let key = s(format!("builtin:{}", chosen.file));
            let id = {
                let mut shelf = self.mods.borrow_mut();
                let reader = &mut shelf.reader;
                if reader.path == key && reader.stamp.is_some() {
                    return;
                }
                reader.reading += 1;
                *reader = Reader { path: key, stamp: None, reading: reader.reading };
                reader.reading
            };
            self.read_readme(id, Some((readme::Stamp::default(), readme::parse_inline(md, pictures))));
            return;
        }
        let path = chosen.readme;
        let (known, id) = {
            let mut shelf = self.mods.borrow_mut();
            let reader = &mut shelf.reader;
            reader.reading += 1;
            if reader.path != path {
                *reader = Reader { path: path.clone(), stamp: None, reading: reader.reading };
                ui.set_readme(ModelRc::default());
                ui.set_scrolled(0.0);
            }
            (reader.stamp.clone(), reader.reading)
        };
        if path.is_empty() {
            return;
        }
        let read = move || readme::read(Path::new(path.as_str()), known.as_ref());
        if offscreen {
            return self.read_readme(id, read());
        }
        std::thread::spawn(move || {
            let found = read();
            post(move |app| app.read_readme(id, found));
        });
    }

    fn read_readme(&self, id: u64, found: Option<(readme::Stamp, Vec<readme::Block>)>) {
        let Some((stamp, mut blocks)) = found else { return };
        let mut shelf = self.mods.borrow_mut();
        if shelf.reader.reading != id {
            return;
        }
        shelf.reader.stamp = Some(stamp);
        let ui = self.mods_ui();
        let chosen = ui.get_chosen();
        if blocks.first().is_some_and(|block| block.titles(&chosen.title)) {
            blocks.remove(0);
        }
        ui.set_readme(ModelRc::new(VecModel::from(blocks.into_iter().map(readme::Block::row).collect::<Vec<_>>())));
        ui.set_scrolled(0.0);
    }

    fn toggle_mod(&self, file: &str, enable: bool) {
        if self.state.borrow().activity != Activity::Idle || self.mods_ui().get_build_busy() {
            return self.fill_mods(None);
        }
        let can_build = self.mods.borrow().build_refused.is_none();
        if file == builtin::KEROSENE_KEY {
            if enable && can_build && let Some(spec) = crate::mod_builds::spec(crate::mod_builds::KEROSENE) {
                // Built into the default mods folder, then switched on there like any library.
                let fallback = self.mods.borrow().fallback.clone();
                return self.build_mod(spec, Built::Library(crate::install::kerosene::SWITCHED_OFF.to_owned(), fallback));
            }
            return self.fill_mods(None);
        }
        if let Some(built_in) = builtin::find(file) {
            if enable
                && can_build
                && let Some(spec) = crate::mod_builds::spec(built_in.id)
                && let Some(root) = self.built_in_root()
                && builtin::unbuilt(&root, &self.located(), built_in.id)
            {
                return self.build_mod(spec, Built::BuiltIn(built_in.id, root));
            }
            let Some(root) = self.built_in_root() else { return };
            return self.switch_built_in(&root, built_in.id, enable);
        }
        let Some(root) = self.mods.borrow().root.clone() else { return };
        self.switch_library(&root, file, enable);
    }

    /// Switches the built-in `id` in `root`, a folder built-in mods are switched in.
    fn switch_built_in(&self, root: &Path, id: &str, enable: bool) {
        match builtin::toggle(root, &self.located(), id, enable) {
            Ok(()) => self.app().set_message(s("")),
            Err(why) => self.app().set_message(s(format!("{why:#}"))),
        }
        self.fill_mods(None);
    }

    /// Switches the library `file` of the mods folder `root`.
    fn switch_library(&self, root: &Path, file: &str, enable: bool) {
        match library::toggle(root, file, enable) {
            Ok(target) => {
                let renamed = target.strip_prefix(root).ok().and_then(Path::to_str).map(str::to_owned);
                // The read the profile write starts keeps the chosen row under its new name.
                let ui = self.mods_ui();
                let mut chosen = ui.get_chosen();
                if let Some(renamed) = renamed.as_deref().filter(|_| chosen.file == file) {
                    chosen.file = s(renamed);
                    ui.set_chosen(chosen);
                }
                self.app().set_message(s(""));
                self.fill_mods(renamed);
            }
            Err(why) => {
                self.app().set_message(s(format!("{why:#}")));
                self.fill_mods(None);
            }
        }
    }

    /// Builds `spec` off the UI thread, then switches on what it built. Kerosene's build goes into
    /// the default mods folder.
    fn build_mod(&self, spec: &'static crate::mod_builds::Spec, built: Built) {
        if !self.app().get_free() {
            return self.fill_mods(None);
        }
        let ui = self.mods_ui();
        ui.set_build_busy(true);
        self.app().set_message(s(format!("Building {}…", spec.name)));
        let mods = self.mods.borrow().fallback.clone();
        std::thread::spawn(move || {
            let result = crate::mod_builds::build_for_running(spec, &mods).map_err(|why| format!("{why:#}"));
            post(move |app| {
                app.mods_ui().set_build_busy(false);
                // Switched on directly, never through another build: a build that left the mod
                // unbuilt says so when switched on instead.
                match result {
                    Ok(()) => match built {
                        Built::BuiltIn(id, root) => app.switch_built_in(&root, id, true),
                        Built::Library(file, root) => app.switch_library(&root, &file, true),
                    },
                    Err(why) => {
                        app.app().set_message(s(why));
                        app.fill_mods(None);
                    }
                }
            });
        });
    }

    fn import_mod(&self) {
        let Some(root) = self.mods.borrow().root.clone() else { return };
        let Some(source) = pengvin_gui::pick_file("Add a mod") else { return };
        self.mods_ui().set_busy(true);
        std::thread::spawn(move || {
            let result = library::import(&root, &source).map_err(|why| format!("{why:#}"));
            post(move |app| {
                app.mods_ui().set_busy(false);
                match result {
                    Ok(path) => {
                        app.app().set_message(s("Added as disabled."));
                        let file = path.strip_prefix(&root).ok().and_then(Path::to_str).map(str::to_owned);
                        app.fill_mods(file);
                    }
                    Err(why) => app.app().set_message(s(why)),
                }
            });
        });
    }

    fn download_assets(&self, row: &str, include_fur: bool) {
        if row != assets::VILLAIN_WEAR_KEY || !self.app().get_free() || self.mods_ui().get_assets_busy() {
            return;
        }
        let Some(folder) = self.mod_folder(row) else { return };
        let row = row.to_owned();
        self.mods_ui().set_assets_busy(true);
        let start_msg = if include_fur {
            "Downloading Villain Wear assets..."
        } else {
            "Downloading Villain Wear hairstyles..."
        };
        self.app().set_message(s(start_msg));
        std::thread::spawn(move || {
            let result = assets::download_and_install(&folder, include_fur).map_err(|why| format!("{why:#}"));
            post(move |app| {
                app.mods_ui().set_assets_busy(false);
                match result {
                    Ok(()) => {
                        let done_msg = if include_fur {
                            "Villain Wear assets installed."
                        } else {
                            "Villain Wear hairstyles installed."
                        };
                        app.app().set_message(s(done_msg));
                        app.fill_mods(Some(row));
                    }
                    Err(why) => app.app().set_message(s(format!("Villain Wear assets: {why}"))),
                }
            });
        });
    }

    pub(super) fn wire_mods(self: &Rc<Self>) {
        let ui = self.mods_ui();
        let me = self.clone();
        ui.on_filter(move || {
            me.show_mods(None);
            me.show_readme(false);
        });
        let me = self.clone();
        ui.on_chose(move || me.show_readme(false));
        ui.on_open_link(|link| {
            if readme::web(&link) {
                open(&link);
            }
        });
        let me = self.clone();
        ui.on_refresh(move || {
            me.mods.borrow_mut().reader.stamp = None;
            me.fill_mods(None);
        });
        let me = self.clone();
        ui.on_toggle(move |file, on| me.toggle_mod(&file, on));
        let me = self.clone();
        ui.on_install(move || me.import_mod());
        let me = self.clone();
        ui.on_choose_folder(move || {
            if let Some(folder) = pengvin_gui::pick_folder("Choose a folder") {
                me.write("title.mods", Some(&toml::Value::String(folder.display().to_string())));
            }
        });
        let me = self.clone();
        ui.on_drop_folder(move || me.write("title.mods", None));
        let me = self.clone();
        ui.on_browse(move |row| {
            let Some(folder) = me.mod_folder(&row) else { return };
            // The title makes a built-in mod's folder when it first loads it.
            if builtin::find(&row).is_some() && let Err(why) = std::fs::create_dir_all(&folder) {
                return me.app().set_message(s(format!("{}: {why}", folder.display())));
            }
            open(&folder.to_string_lossy());
        });
        let me = self.clone();
        ui.on_download_assets(move |row, include_fur| me.download_assets(&row, include_fur));
        self.wire_kerosene();
        let me = self.clone();
        ui.on_launch(move |with_mods| {
            me.state.borrow_mut().without_mods = !with_mods;
            me.start(Activity::Playing);
        });
    }
}
