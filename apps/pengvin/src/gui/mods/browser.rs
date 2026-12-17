//! Community Mod Browser UI controller for the Mods page.
use std::collections::HashMap;
use std::rc::Rc;

use pengvin_gui::slint::{ModelRc, VecModel};
use pengvin_gui::{BrowserDep, BrowserMod, BrowserStatus};

use super::super::{App, post, s, view};
use crate::mod_browser::{
    self, CatalogMod, CatalogSnapshot, InstallMode, ModStatus, SourceKind, dependents_of_cached,
    resolve_install_plan_cached, scan_statuses,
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
) -> BrowserMod {
    let status = match statuses.get(&item.id) {
        Some(ModStatus::Installed { .. }) => BrowserStatus::Installed,
        Some(ModStatus::UpdateAvailable { .. }) => BrowserStatus::Update,
        _ => BrowserStatus::Available,
    };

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

    pub(super) fn browser_refresh(&self) {
        let source = self.browser_source();
        let ui = self.mods_ui();
        ui.set_browser_source(s(source.label()));
        ui.set_browser_loading(true);
        ui.set_browser_error(s(""));
        let id = {
            let mut shelf = self.mods.borrow_mut();
            shelf.browser.loading_id += 1;
            shelf.browser.last_source = Some(source);
            shelf.browser.loading_id
        };
        std::thread::spawn(move || {
            let result = mod_browser::fetch_catalog(source).map_err(|why| format!("{why:#}"));
            post(move |app| app.browser_loaded(id, result));
        });
    }

    pub(super) fn browser_loaded(&self, id: u64, result: Result<CatalogSnapshot, String>) {
        if self.mods.borrow().browser.loading_id != id {
            return;
        }
        let ui = self.mods_ui();
        ui.set_browser_loading(false);
        match result {
            Ok(snapshot) => {
                let categories = snapshot.catalog.categories();
                ui.set_browser_source(s(snapshot.source.label()));
                ui.set_browser_commit(s(short_commit(&snapshot.commit)));
                ui.set_browser_error(s(""));
                ui.set_browser_categories(view::strings(categories.iter().map(String::as_str)));
                ui.set_browser_category(0);
                {
                    let mut shelf = self.mods.borrow_mut();
                    shelf.browser.categories = categories;
                    shelf.browser.snapshot = Some(snapshot);
                }
                self.refresh_browser_statuses();
                self.show_browser(None);
            }
            Err(why) => {
                ui.set_browser_error(s(why));
                ui.set_browser_items(ModelRc::default());
                ui.set_browser_chosen(BrowserMod::default());
                ui.set_browser_deps(ModelRc::default());
                ui.set_browser_required_by(ModelRc::default());
                ui.set_browser_has_installed_dependents(false);
            }
        }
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
            .map(|item| to_browser_mod(snapshot, item, &shelf.browser.statuses, has_root))
            .collect();

        let wanted = select_id.unwrap_or_else(|| ui.get_browser_chosen().id.to_string());
        let chosen = shown
            .iter()
            .find(|item| item.id.as_str() == wanted)
            .or_else(|| shown.first())
            .cloned()
            .unwrap_or_default();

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

    pub(super) fn browser_install(&self, id: &str, mode: InstallMode) {
        if !self.app().get_free() || self.mods_ui().get_build_busy() {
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
        let ui = self.mods_ui();
        ui.set_build_busy(true);
        ui.set_browser_status(s("Preparing installation…"));
        self.app().set_message(s(""));
        std::thread::spawn(move || {
            let result = mod_browser::install_mod(&snapshot, &target_id, &root, mode, |msg| {
                post(move |app| app.mods_ui().set_browser_status(s(msg)));
            })
            .map_err(|why| format!("{why:#}"));
            post(move |app| {
                let ui = app.mods_ui();
                ui.set_build_busy(false);
                ui.set_browser_status(s(""));
                match result {
                    Ok(names) => {
                        app.app().set_success(s(format!("Installed {}.", names.join(", "))));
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
        ui.on_browser_chose(move || me.fill_browser_relations());
        let me = self.clone();
        ui.on_browser_select_id(move |id| me.browser_select_id(&id));
        let me = self.clone();
        ui.on_browser_install(move |id| me.browser_install(&id, InstallMode::PrebuiltPreferred));
        let me = self.clone();
        ui.on_browser_install_source(move |id| me.browser_install(&id, InstallMode::SourceOnly));
        let me = self.clone();
        ui.on_browser_remove(move |id| me.browser_remove(&id));
    }
}
