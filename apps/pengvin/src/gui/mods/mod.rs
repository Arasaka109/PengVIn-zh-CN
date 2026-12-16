//! The Mods page: the libraries and plug-ins in the folder `title.mods` names, as the
//! title's loader will see them, or in the default mods folder while `title.mods` is unset, and
//! the mods PengVIn carries itself. Files are inspected and renamed here, never loaded.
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

use super::{Activity, App, open, post, s, view};
use crate::settings::Settings;

/// What the page lists: every entry of the last read, before the search narrows it.
#[derive(Default)]
pub(super) struct Shelf {
    root: Option<PathBuf>,
    /// The root is the profile's `title.mods`, not the default folder.
    in_profile: bool,
    /// The folder the install fills, listed while `title.mods` is unset.
    fallback: PathBuf,
    /// The folder's, then the built-in ones.
    all: Vec<ModEntry>,
    reading: u64,
    reader: Reader,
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

/// The folder the page lists, and whether the profile names it: `title.mods`, or while that is
/// unset the default mods folder once the install made it.
fn listed(asi: Option<&Path>, fallback: &Path) -> Option<(PathBuf, bool)> {
    match asi {
        Some(folder) => Some((folder.to_path_buf(), true)),
        None => fallback.is_dir().then(|| (fallback.to_path_buf(), false)),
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

    /// The folder a row keeps its files in: the mods folder for no row.
    fn mod_folder(&self, row: &str) -> Option<PathBuf> {
        match builtin::find(row) {
            Some(built_in) => self.with_settings(|settings| built_in.path(settings)),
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
        let (root, in_profile) = self
            .with_settings(|settings| listed(settings.title.mods.as_deref(), &self.mods.borrow().fallback))
            .flatten()
            .unzip();
        let in_profile = in_profile.unwrap_or(false);
        let ui = self.mods_ui();
        ui.set_folder(s(root.as_deref().map(|r| r.display().to_string()).unwrap_or_default()));
        ui.set_in_profile(in_profile);
        ui.set_own_folder(self.state.borrow().snapshot.as_ref().is_some_and(|snapshot| snapshot.sets("title.mods")));
        let id = {
            let mut shelf = self.mods.borrow_mut();
            shelf.reading += 1;
            shelf.root = root.clone();
            shelf.in_profile = in_profile;
            shelf.reading
        };
        let Some(root) = root else {
            self.listed_mods(id, Ok(library::Listing::default()), select);
            return self.show_readme(offscreen);
        };
        let read = move || library::list(&root).map_err(|why| format!("{why:#}"));
        if offscreen {
            self.listed_mods(id, read(), select);
            return self.show_readme(true);
        }
        ui.set_busy(true);
        std::thread::spawn(move || {
            let listing = read();
            post(move |app| {
                app.listed_mods(id, listing, select);
                app.show_readme(false);
            });
        });
    }

    fn listed_mods(&self, id: u64, listing: Result<library::Listing, String>, select: Option<String>) {
        if self.mods.borrow().reading != id {
            return;
        }
        let ui = self.mods_ui();
        ui.set_busy(false);
        let (entries, problem) = match listing {
            Ok(listing) => (listing.entries, listing.problem),
            Err(why) => (Vec::new(), why),
        };
        // Mods in a folder that has a problem are not started, so there is a choice to make there too.
        let folder = self.mods.borrow().in_profile && (!problem.is_empty() || entries.iter().any(|entry| entry.enabled));
        ui.set_modded(folder || self.with_settings(builtin::chosen).unwrap_or(false));
        ui.set_problem(s(problem));
        let built_in = self.with_settings(|settings| builtin::BUILT_IN.each_ref().map(|mod_| mod_.row(settings)));
        self.mods.borrow_mut().all = entries.into_iter().map(library::Entry::row).chain(built_in.into_iter().flatten()).collect();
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
        let path = ui.get_chosen().readme;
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
        if self.state.borrow().activity != Activity::Idle {
            return self.fill_mods(None);
        }
        if let Some(built_in) = builtin::find(file) {
            return self.write(built_in.key, Some(&toml::Value::Boolean(enable)));
        }
        let (root, in_profile) = {
            let shelf = self.mods.borrow();
            let Some(root) = shelf.root.clone() else { return };
            (root, shelf.in_profile)
        };
        match library::toggle(&root, file, enable) {
            Ok(target) => {
                let renamed = target.strip_prefix(&root).ok().and_then(Path::to_str).map(str::to_owned);
                // The read the profile write starts keeps the chosen row under its new name.
                let ui = self.mods_ui();
                let mut chosen = ui.get_chosen();
                if let Some(renamed) = renamed.as_deref().filter(|_| chosen.file == file) {
                    chosen.file = s(renamed);
                    ui.set_chosen(chosen);
                }
                self.app().set_message(s(""));
                self.fill_mods(renamed);
                // A mod switched on in the default folder: the profile loads mods from there.
                if enable && !in_profile {
                    self.write("title.mods", Some(&toml::Value::String(root.display().to_string())));
                }
            }
            Err(why) => {
                self.app().set_message(s(format!("{why:#}")));
                self.fill_mods(None);
            }
        }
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

    fn download_assets(&self, row: &str) {
        if row != assets::VILLAIN_WEAR_KEY || !self.app().get_free() || self.mods_ui().get_assets_busy() {
            return;
        }
        let Some(folder) = self.mod_folder(row) else { return };
        let row = row.to_owned();
        self.mods_ui().set_assets_busy(true);
        self.app().set_message(s("Downloading Villain Wear assets..."));
        std::thread::spawn(move || {
            let result = assets::download_and_install(&folder).map_err(|why| format!("{why:#}"));
            post(move |app| {
                app.mods_ui().set_assets_busy(false);
                match result {
                    Ok(()) => {
                        app.app().set_message(s("Villain Wear assets installed."));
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
        ui.on_choose_folder(move |row| {
            let key = builtin::find(&row).map_or("title.mods", |built_in| built_in.folder);
            if let Some(folder) = pengvin_gui::pick_folder("Choose a folder") {
                me.write(key, Some(&toml::Value::String(folder.display().to_string())));
            }
        });
        let me = self.clone();
        ui.on_drop_folder(move || me.write("title.mods", None));
        let me = self.clone();
        ui.on_browse(move |row| {
            let Some(folder) = me.mod_folder(&row) else { return };
            // The title makes a built-in mod's folder at its first start with it.
            if builtin::find(&row).is_some() && let Err(why) = std::fs::create_dir_all(&folder) {
                return me.app().set_message(s(format!("{}: {why}", folder.display())));
            }
            open(&folder.to_string_lossy());
        });
        let me = self.clone();
        ui.on_download_assets(move |row| me.download_assets(&row));
        self.wire_kerosene();
        let me = self.clone();
        ui.on_launch(move |with_mods| {
            me.state.borrow_mut().without_mods = !with_mods;
            me.start(Activity::Playing);
        });
    }
}
