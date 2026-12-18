//! Community Mod Browser UI controller for the Mods page.
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use pengvin_gui::slint::{Image, ModelRc, VecModel};
use pengvin_gui::{BrowserDep, BrowserMod, BrowserSource, BrowserStatus, ModEntry};

use super::icon;
use super::super::{App, post, s, view};
use crate::mod_browser::{
    self, Catalog, CatalogMod, CatalogSnapshot, InstallMode, ModStatus, Origin, SourceKind,
    dependents_of_cached, resolve_install_plan_cached, scan_statuses, sources,
};

#[derive(Default)]
pub(super) struct BrowserState {
    pub snapshot: Option<CatalogSnapshot>,
    pub categories: Vec<String>,
    /// Cached per-mod install/update status; refreshed on catalog load and folder/install changes
    /// rather than hitting disk on every search keystroke.
    pub statuses: HashMap<String, ModStatus>,
    pub loading_id: u64,
    pub last_source: Option<SourceKind>,
    /// Where the added sources are kept; `None` means `mod-sources.toml` in the config folder.
    pub sources_file: Option<PathBuf>,
    /// Set to stop the running load's fetches once a newer load replaces it.
    pub cancel_load: Arc<AtomicBool>,
    /// Why the sources file could not be read, as last shown; cleared once it reads again.
    pub file_problem: String,
    /// The icons the catalog gives its mods, decoded once per catalog.
    pub icons: HashMap<String, Image>,
}

/// What a load's thread works from.
pub(super) struct BrowserLoad {
    pub id: u64,
    pub links: Vec<sources::SourceLink>,
    /// Whether checkouts of sources not in `links` may be deleted: only when the whole sources
    /// file was read.
    pub prune: bool,
    pub file_problem: String,
    pub cancel: Arc<AtomicBool>,
}

impl BrowserState {
    fn sources_file(&self) -> PathBuf {
        self.sources_file.clone().unwrap_or_else(sources::sources_file)
    }
}

fn to_browser_source(origin: &Origin) -> BrowserSource {
    let detail = if !origin.commit.is_empty() {
        let what = if origin.single_mod {
            "Single mod".to_owned()
        } else {
            format!("Catalog · {} {}", origin.listed, if origin.listed == 1 { "mod" } else { "mods" })
        };
        format!("{what} · {}", short_commit(&origin.commit))
    } else {
        String::new()
    };
    BrowserSource {
        key: s(origin.link.as_ref().map(sources::SourceLink::canonical).unwrap_or_default()),
        label: s(&origin.label),
        detail: s(detail),
        problem: s(&origin.problem),
        link: s(origin.link.as_ref().map(sources::SourceLink::web_url).unwrap_or_default()),
        builtin: origin.link.is_none(),
    }
}

fn short_commit(commit: &str) -> &str {
    commit.get(..9).unwrap_or(commit)
}

fn matches_browser(item: &CatalogMod, query: &str, category: Option<&str>) -> bool {
    if let Some(cat) = category
        && !item.category.eq_ignore_ascii_case(cat)
    {
        return false;
    }
    if query.is_empty() {
        return true;
    }
    let haystacks = [
        item.id.as_str(),
        item.name.as_str(),
        item.author.as_str(),
        item.category.as_str(),
        item.summary.as_str(),
        item.description.as_str(),
    ];
    query.split_whitespace().all(|word| {
        haystacks.iter().any(|field| field.to_lowercase().contains(word))
            || item.requires.iter().any(|dep| dep.to_lowercase().contains(word))
    })
}

fn to_browser_mod(
    snapshot: &CatalogSnapshot,
    item: &CatalogMod,
    statuses: &HashMap<String, ModStatus>,
    has_root: bool,
    installed: &[ModEntry],
    icon: Option<&Image>,
) -> BrowserMod {
    let status = match statuses.get(&item.id) {
        Some(ModStatus::Installed { .. } | ModStatus::OtherSource { .. }) => BrowserStatus::Installed,
        Some(ModStatus::UpdateAvailable { .. }) => BrowserStatus::Update,
        _ => BrowserStatus::Available,
    };
    let managed = statuses.get(&item.id).is_some_and(ModStatus::managed);

    let requires_summary = item
        .requires
        .iter()
        .map(|dep_id| {
            snapshot
                .catalog
                .get(dep_id)
                .map_or(dep_id.as_str(), |dep| dep.name.as_str())
        })
        .collect::<Vec<_>>()
        .join(", ");

    let missing_deps_count = if has_root {
        resolve_install_plan_cached(&snapshot.catalog, &item.id, statuses)
            .map(|plan| i32::try_from(plan.missing_deps.len()).unwrap_or(i32::MAX))
            .unwrap_or(0)
    } else {
        i32::try_from(item.requires.len()).unwrap_or(i32::MAX)
    };

    let version_label = if item.version.is_empty() {
        String::new()
    } else {
        format!("v{}", item.version)
    };
    let byline = [item.author.as_str(), version_label.as_str()]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("  /  ");

    BrowserMod {
        id: s(&item.id),
        name: s(&item.name),
        byline: s(byline),
        version: s(&item.version),
        category: s(&item.category),
        summary: s(&item.summary),
        description: s(&item.description),
        library: s(&item.library),
        hotkeys: s(&item.hotkeys),
        notes: s(&item.notes),
        upstream: s(&item.upstream),
        requires_summary: s(requires_summary),
        missing_deps_count,
        cxx: item.cxx,
        has_source: item.has_source(),
        has_prebuilt: item.prebuilt.is_some(),
        prebuilt_info: s(match item.prebuilt.as_ref() {
            Some(p) => {
                let mut parts = vec![format!("Third-party prebuilt ({})", p.source_label())];
                let sz = p.format_size();
                if !sz.is_empty() {
                    parts.push(sz);
                }
                parts.push("SHA-256 verified".to_owned());
                parts.join("  ·  ")
            }
            None => String::new(),
        }),
        status,
        origin: s(snapshot
            .origin_of(item)
            .filter(|origin| origin.link.is_some())
            .map(|origin| origin.label.as_str())
            .unwrap_or_default()),
        managed,
        other_source: matches!(statuses.get(&item.id), Some(ModStatus::OtherSource { .. })),
        ..tile(installed, &item.id, &item.name, icon)
    }
}

/// The tile of the mod `id` named `name`: its row's on the Installed list, where it is installed or
/// offered, else the `icon` its catalog gives it, else its initial on its tint.
fn tile(installed: &[ModEntry], id: &str, name: &str, icon: Option<&Image>) -> BrowserMod {
    let packaged = |file: &str| file.strip_prefix(id).is_some_and(|rest| rest.starts_with('/'));
    match installed.iter().find(|row| packaged(&row.file) || row.file.strip_prefix('/') == Some(id)) {
        Some(row) => BrowserMod {
            icon: row.icon.clone(),
            wordmark: row.wordmark,
            initial: row.initial.clone(),
            tint: row.tint,
            ..BrowserMod::default()
        },
        None => BrowserMod {
            icon: icon.cloned().unwrap_or_default(),
            initial: s(icon::initial(name)),
            tint: icon::tint(name),
            ..BrowserMod::default()
        },
    }
}

impl App {
    pub(super) fn browser_source(&self) -> SourceKind {
        SourceKind::pick(self.state.borrow().diagnostics)
    }

    pub(super) fn browser_open(&self) {
        let source = self.browser_source();
        let needs_load = {
            let shelf = self.mods.borrow();
            shelf.browser.snapshot.is_none() || shelf.browser.last_source != Some(source)
        };
        if needs_load {
            self.browser_refresh();
        } else {
            self.refresh_browser_statuses();
            self.show_browser(None);
        }
    }

    /// Re-scans installed status for all catalog mods from `shelf.root` into the in-memory cache.
    pub(super) fn refresh_browser_statuses(&self) {
        let mut shelf = self.mods.borrow_mut();
        let statuses = match (shelf.browser.snapshot.as_ref(), shelf.root.as_deref()) {
            (Some(snapshot), Some(root)) => scan_statuses(&snapshot.catalog, root),
            _ => HashMap::new(),
        };
        shelf.browser.statuses = statuses;
    }

    /// Called when Developer settings are toggled so the browser switches between Radicle and GitHub.
    pub(crate) fn browser_source_changed(&self) {
        let ui = self.mods_ui();
        let source = self.browser_source();
        ui.set_browser_source(s(source.label()));
        if ui.get_browsing() {
            self.browser_refresh();
        } else {
            let mut shelf = self.mods.borrow_mut();
            shelf.browser.snapshot = None;
            shelf.browser.statuses.clear();
        }
    }

    /// Reloads the catalog and the added sources. Allowed while a load runs: this one replaces it.
    pub(super) fn browser_refresh(&self) {
        let source = self.browser_source();
        let load = self.browser_start_load(source);
        std::thread::spawn(move || {
            let snapshot = mod_browser::fetch_all(source, &load.links, load.prune, &load.cancel);
            post(move |app| app.browser_loaded(load.id, snapshot, load.file_problem));
        });
    }

    /// Starts a load from `source`: stops the load it replaces, reads the sources file, and lists
    /// its sources at once, so one whose seed hangs can be removed before the load ends.
    pub(super) fn browser_start_load(&self, source: SourceKind) -> BrowserLoad {
        let ui = self.mods_ui();
        ui.set_browser_source(s(source.label()));
        ui.set_browser_loading(true);
        ui.set_browser_error(s(""));
        let (id, file, cancel) = {
            let mut shelf = self.mods.borrow_mut();
            shelf.browser.loading_id += 1;
            shelf.browser.last_source = Some(source);
            // The load this one replaces stops its fetches, so it lets go of the build lock.
            shelf.browser.cancel_load.store(true, Ordering::Relaxed);
            shelf.browser.cancel_load = Arc::new(AtomicBool::new(false));
            (shelf.browser.loading_id, shelf.browser.sources_file(), shelf.browser.cancel_load.clone())
        };
        // A sources file that does not parse is reported, not overwritten or treated as empty. No
        // checkout is deleted unless every line was read.
        let (links, prune, file_problem) = match sources::load_from(&file) {
            Ok(loaded) if loaded.left_out.is_empty() => (loaded.links, true, String::new()),
            Ok(loaded) => (loaded.links, false, loaded.left_out.join(" ")),
            Err(why) => (Vec::new(), false, format!("{why:#}")),
        };
        let mut listed = CatalogSnapshot::builtin(source, String::new(), Catalog::default());
        for link in &links {
            listed.add_failed(link.clone(), String::new());
        }
        let rows: Vec<BrowserSource> = listed.origins.iter().map(to_browser_source).collect();
        ui.set_browser_added_count(i32::try_from(links.len()).unwrap_or(i32::MAX));
        ui.set_browser_sources(ModelRc::new(VecModel::from(rows)));
        BrowserLoad { id, links, prune, file_problem, cancel }
    }

    /// Saves a GitHub, GTAHub or Radicle link as an added source, then reloads the catalog with it. Allowed
    /// while a load runs: the reload replaces it.
    pub(super) fn browser_add_source(&self, input: &str) {
        let ui = self.mods_ui();
        if ui.get_build_busy() {
            return;
        }
        let file = self.mods.borrow().browser.sources_file();
        match sources::add_to(&file, input) {
            Ok(_) => {
                ui.set_browser_source_problem(s(""));
                ui.set_browser_source_input(s(""));
                self.browser_refresh();
            }
            Err(why) => ui.set_browser_source_problem(s(format!("{why:#}"))),
        }
    }

    /// Removes an added source and reloads. Allowed while a load runs (its row is listed as the load
    /// starts), so a source whose seed hangs can be removed without editing the file.
    pub(super) fn browser_remove_source(&self, key: &str) {
        let ui = self.mods_ui();
        if ui.get_build_busy() {
            return;
        }
        let file = self.mods.borrow().browser.sources_file();
        match sources::remove_from(&file, key) {
            Ok(()) => {
                ui.set_browser_source_problem(s(""));
                self.browser_refresh();
            }
            Err(why) => ui.set_browser_source_problem(s(format!("{why:#}"))),
        }
    }

    /// Shows the snapshot of load `id`, unless a newer load replaced it. `file_problem` says why the
    /// sources file could not be read, or is empty when it was.
    pub(super) fn browser_loaded(&self, id: u64, snapshot: CatalogSnapshot, file_problem: String) {
        if self.mods.borrow().browser.loading_id != id {
            return;
        }
        let ui = self.mods_ui();
        ui.set_browser_loading(false);
        {
            // The file's problem is shown until it reads again; a problem from adding or removing a
            // source is left as it is.
            let mut shelf = self.mods.borrow_mut();
            if !file_problem.is_empty() {
                ui.set_browser_source_problem(s(&file_problem));
            } else if !shelf.browser.file_problem.is_empty()
                && ui.get_browser_source_problem().as_str() == shelf.browser.file_problem
            {
                ui.set_browser_source_problem(s(""));
            }
            shelf.browser.file_problem = file_problem;
        }
        let categories = snapshot.catalog.categories();
        ui.set_browser_source(s(snapshot.source.label()));
        ui.set_browser_commit(s(short_commit(&snapshot.commit)));
        let rows: Vec<BrowserSource> = snapshot.origins.iter().map(to_browser_source).collect();
        ui.set_browser_added_count(i32::try_from(rows.len().saturating_sub(1)).unwrap_or(i32::MAX));
        ui.set_browser_sources(ModelRc::new(VecModel::from(rows)));
        // With nothing listed, say why: the built-in catalog's problem, else the first source's.
        let problem = if snapshot.catalog.mods.is_empty() {
            snapshot
                .origins
                .iter()
                .map(|origin| origin.problem.as_str())
                .find(|problem| !problem.is_empty())
                .unwrap_or_default()
        } else {
            ""
        };
        ui.set_browser_error(s(problem));
        ui.set_browser_categories(view::strings(categories.iter().map(String::as_str)));
        ui.set_browser_category(0);
        {
            let mut shelf = self.mods.borrow_mut();
            shelf.browser.categories = categories;
            shelf.browser.icons = snapshot
                .catalog
                .mods
                .iter()
                .filter_map(|item| Some((item.id.clone(), icon::Icon::from_catalog(&item.icon)?.image())))
                .filter(|(_, image)| image.size().width > 0)
                .collect();
            shelf.browser.snapshot = Some(snapshot);
        }
        self.refresh_browser_statuses();
        self.mark_updates();
        self.show_mods(None);
        self.show_browser(None);
    }

    /// Filters and renders the browser list purely from the cached catalog and status map.
    pub(super) fn show_browser(&self, select_id: Option<String>) {
        let ui = self.mods_ui();
        let query = ui.get_browser_query().to_lowercase();
        let cat_idx = usize::try_from(ui.get_browser_category()).unwrap_or(0);
        let shelf = self.mods.borrow();
        let Some(snapshot) = shelf.browser.snapshot.as_ref() else {
            return;
        };
        let has_root = shelf.root.is_some();
        let category = if cat_idx > 0 {
            shelf.browser.categories.get(cat_idx).map(String::as_str)
        } else {
            None
        };

        let shown: Vec<BrowserMod> = snapshot
            .catalog
            .mods
            .iter()
            .filter(|item| matches_browser(item, &query, category))
            .map(|item| to_browser_mod(snapshot, item, &shelf.browser.statuses, has_root, &shelf.all, shelf.browser.icons.get(&item.id)))
            .collect();

        let wanted = select_id.unwrap_or_else(|| ui.get_browser_chosen().id.to_string());
        let chosen = shown
            .iter()
            .find(|item| item.id.as_str() == wanted)
            .or_else(|| shown.first())
            .cloned()
            .unwrap_or_default();

        if chosen.id != ui.get_browser_chosen().id {
            ui.set_browser_removing(s(""));
        }
        ui.set_browser_items(ModelRc::new(VecModel::from(shown)));
        ui.set_browser_chosen(chosen);
        drop(shelf);
        self.fill_browser_relations();
    }

    pub(super) fn fill_browser_relations(&self) {
        let ui = self.mods_ui();
        let chosen_id = ui.get_browser_chosen().id.to_string();
        let shelf = self.mods.borrow();
        let Some(snapshot) = shelf.browser.snapshot.as_ref() else {
            ui.set_browser_deps(ModelRc::default());
            ui.set_browser_required_by(ModelRc::default());
            ui.set_browser_has_installed_dependents(false);
            return;
        };
        let deps: Vec<BrowserDep> = snapshot
            .catalog
            .get(&chosen_id)
            .map(|item| {
                item.requires
                    .iter()
                    .map(|dep_id| {
                        let dep_entry = snapshot.catalog.get(dep_id);
                        let name = dep_entry.map_or(dep_id.as_str(), |d| d.name.as_str());
                        let installed = shelf
                            .browser
                            .statuses
                            .get(dep_id)
                            .is_some_and(ModStatus::is_installed);
                        BrowserDep { id: s(dep_id), name: s(name), installed }
                    })
                    .collect()
            })
            .unwrap_or_default();

        let rev = dependents_of_cached(&snapshot.catalog, &chosen_id, &shelf.browser.statuses);
        let has_installed_dependents = rev.iter().any(|d| d.installed);
        let required_by: Vec<BrowserDep> = rev
            .into_iter()
            .map(|d| BrowserDep { id: s(d.id), name: s(d.name), installed: d.installed })
            .collect();

        ui.set_browser_deps(ModelRc::new(VecModel::from(deps)));
        ui.set_browser_required_by(ModelRc::new(VecModel::from(required_by)));
        ui.set_browser_has_installed_dependents(has_installed_dependents);
    }

    pub(super) fn browser_select_id(&self, id: &str) {
        let ui = self.mods_ui();
        let visible = {
            let shelf = self.mods.borrow();
            let query = ui.get_browser_query().to_lowercase();
            let cat_idx = usize::try_from(ui.get_browser_category()).unwrap_or(0);
            let category = if cat_idx > 0 {
                shelf.browser.categories.get(cat_idx).map(String::as_str)
            } else {
                None
            };
            shelf
                .browser
                .snapshot
                .as_ref()
                .and_then(|snap| snap.catalog.get(id))
                .is_some_and(|item| matches_browser(item, &query, category))
        };
        if !visible {
            ui.set_browser_query(s(""));
            ui.set_browser_category(0);
        }
        self.show_browser(Some(id.to_owned()));
    }

    /// Installs the catalog's `id` over the one in the folder, which keeps its switch.
    pub(super) fn browser_update(&self, id: &str) {
        self.browser_install(id, None);
    }

    /// Installs the catalog's `id` in `mode`, or, without one, updates it.
    pub(super) fn browser_install(&self, id: &str, mode: Option<InstallMode>) {
        // While sources are fetched, an install would wait on the build lock behind them.
        let ui = self.mods_ui();
        if !self.app().get_free() || ui.get_build_busy() || ui.get_browser_loading() {
            return;
        }
        let (snapshot, root) = {
            let shelf = self.mods.borrow();
            (shelf.browser.snapshot.clone(), shelf.root.clone())
        };
        let (Some(snapshot), Some(root)) = (snapshot, root) else {
            return;
        };
        let target_id = id.to_owned();
        let name = snapshot.catalog.get(id).map_or(id, |item| item.name.as_str());
        ui.set_working(s(format!("Installing {name}…")));
        ui.set_build_busy(true);
        ui.set_browser_status(s("Preparing installation…"));
        self.app().set_message(s(""));
        std::thread::spawn(move || {
            let progress = |msg: String| post(move |app| app.mods_ui().set_browser_status(s(msg)));
            let result = match mode {
                Some(mode) => mod_browser::install_mod(&snapshot, &target_id, &root, mode, progress),
                None => mod_browser::update_mod(&snapshot, &target_id, &root, progress),
            }
            .map_err(|why| format!("{why:#}"));
            post(move |app| {
                let ui = app.mods_ui();
                ui.set_build_busy(false);
                ui.set_working(s(""));
                ui.set_browser_status(s(""));
                match result {
                    Ok(names) => {
                        let done = if mode.is_some() { "Installed" } else { "Updated" };
                        app.app().set_success(s(format!("{done} {}.", names.join(", "))));
                        app.refresh_browser_statuses();
                        app.fill_mods(None);
                        app.show_browser(Some(target_id));
                    }
                    Err(why) => {
                        app.app().set_message(s(why));
                        app.refresh_browser_statuses();
                        app.show_browser(Some(target_id));
                    }
                }
            });
        });
    }

    pub(super) fn browser_remove(&self, id: &str) {
        if !self.app().get_free() || self.mods_ui().get_build_busy() {
            return;
        }
        self.mods_ui().set_browser_removing(s(""));
        let Some(root) = self.mods.borrow().root.clone() else {
            return;
        };
        match mod_browser::remove_mod(&root, id) {
            Ok(()) => {
                self.app().set_success(s(format!("Removed {id}.")));
                self.refresh_browser_statuses();
                self.fill_mods(None);
                self.show_browser(Some(id.to_owned()));
            }
            Err(why) => {
                self.app().set_message(s(format!("{why:#}")));
            }
        }
    }

    pub(super) fn wire_browser(self: &Rc<Self>) {
        let ui = self.mods_ui();
        ui.set_browser_source(s(self.browser_source().label()));

        let me = self.clone();
        ui.on_browser_open(move || me.browser_open());
        let me = self.clone();
        ui.on_browser_refresh(move || me.browser_refresh());
        let me = self.clone();
        ui.on_browser_filter(move || me.show_browser(None));
        let me = self.clone();
        ui.on_browser_chose(move || {
            me.mods_ui().set_browser_removing(s(""));
            me.fill_browser_relations();
        });
        let me = self.clone();
        ui.on_browser_select_id(move |id| me.browser_select_id(&id));
        let me = self.clone();
        ui.on_browser_install(move |id| me.browser_install(&id, Some(InstallMode::PrebuiltPreferred)));
        let me = self.clone();
        ui.on_browser_install_source(move |id| me.browser_install(&id, Some(InstallMode::SourceOnly)));
        let me = self.clone();
        ui.on_browser_update(move |id| me.browser_update(&id));
        let me = self.clone();
        ui.on_browser_remove(move |id| me.browser_remove(&id));
        let me = self.clone();
        ui.on_browser_add_source(move |input| me.browser_add_source(&input));
        let me = self.clone();
        ui.on_browser_remove_source(move |key| me.browser_remove_source(&key));
    }
}
