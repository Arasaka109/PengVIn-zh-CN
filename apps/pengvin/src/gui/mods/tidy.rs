//! Keeping the Mods page tidy: the order of its lists, the starred mods, and removing the mods that
//! Browse installed.
use std::path::PathBuf;
use std::rc::Rc;

use pengvin_gui::ModEntry;
use pengvin_gui::locale::en;
use pengvin_runtime::mods::discover_packages;

use super::super::{App, s, worded};
use super::count;
use crate::mod_browser;

/// What the removal dialog asks about, kept until it is answered.
#[derive(Default)]
pub(super) struct Removal {
    root: PathBuf,
    /// Each mod's id and name.
    mods: Vec<(String, String)>,
    /// They were picked for being off: one switched on since stays.
    unused: bool,
}

impl Removal {
    /// Removes the mods: the names of those it did, and why the others are still there.
    fn carry_out(self) -> (Vec<String>, Vec<String>) {
        let plan = discover_packages(&self.root);
        let on = |id: &str| plan.all.iter().any(|found| found.id == id && found.enabled);
        let (mut removed, mut failed) = (Vec::new(), Vec::new());
        for (id, name) in self.mods.into_iter().filter(|(id, _)| !self.unused || !on(id)) {
            match mod_browser::remove_mod(&self.root, &id) {
                Ok(()) => removed.push(name),
                Err(why) => failed.push(format!("{name}: {why:#}")),
            }
        }
        (removed, failed)
    }
}

/// Sorts the Installed list by name, the mods that are on ahead of the others when `enabled_first`.
/// The mods PengVIn has yet to build stay under their heading, after the rest.
pub(super) fn arrange(rows: &mut [ModEntry], enabled_first: bool) {
    rows.sort_by_cached_key(|row| (row.offered, enabled_first && !row.enabled, row.title.to_lowercase()));
}

/// Whether Remove disabled mods takes `row`.
pub(super) fn unused(row: &ModEntry) -> bool {
    row.removable && !row.enabled
}

impl App {
    fn star_mod(&self, id: &str, on: bool) {
        let saved = self.state.borrow_mut().preferences.set_favorite_mod(id, on);
        self.mods_kept(saved);
    }

    /// Shows both lists again after a preference they follow was saved, or says why it was not.
    fn mods_kept(&self, saved: Result<(), crate::run::failure::Failure>) {
        if let Err(failure) = saved {
            self.app().set_message(s(failure.message()));
        }
        self.show_order();
        self.show_mods(None);
        self.show_readme(false);
        self.show_browser(None);
    }

    fn show_order(&self) {
        let ui = self.mods_ui();
        let state = self.state.borrow();
        ui.set_enabled_first(state.preferences.enabled_mods_first());
        ui.set_newest_first(state.preferences.newest_mods_first());
    }

    /// Asks before removing the row `file`, or with none, every mod from Browse that is off.
    fn ask_remove_mods(&self, file: &str) {
        let ui = self.mods_ui();
        let removal = {
            let shelf = self.mods.borrow();
            let Some(root) = shelf.root.clone() else { return };
            let wanted = |row: &&ModEntry| if file.is_empty() { unused(row) } else { row.removable && row.file == file };
            let mods = shelf.all.iter().filter(wanted).map(|row| (row.id.to_string(), row.title.to_string())).collect();
            Removal { root, mods, unused: file.is_empty() }
        };
        let Some((_, first)) = removal.mods.first() else { return };
        let going = |id: &str| removal.mods.iter().any(|(gone, _)| gone == id);
        let plan = discover_packages(&removal.root);
        let needed_by: Vec<&str> = plan
            .all
            .iter()
            .filter(|found| found.enabled && !going(&found.id) && found.requires.iter().any(|id| going(id)))
            .map(|found| found.name())
            .collect();
        ui.set_remove_name(s(first));
        ui.set_remove_count(count(removal.mods.len()));
        ui.set_remove_list(s(removal.mods.iter().map(|(_, name)| name.as_str()).collect::<Vec<_>>().join(", ")));
        ui.set_remove_needed_by(s(needed_by.join(", ")));
        self.mods.borrow_mut().removal = removal;
        ui.set_remove_open(true);
    }

    /// Removes the mods the dialog asked about, off the UI thread: some hold hundreds of megabytes.
    fn remove_mods(&self) {
        let removal = std::mem::take(&mut self.mods.borrow_mut().removal);
        let ui = self.mods_ui();
        if removal.mods.is_empty() || !self.app().get_free() || ui.get_busy() || ui.get_build_busy() {
            return;
        }
        ui.set_build_busy(true);
        self.app().set_message(s(""));
        self.app().set_success(s(""));
        self.off_thread(
            false,
            move || removal.carry_out(),
            |app, (removed, failed)| {
                app.mods_ui().set_build_busy(false);
                match removed.as_slice() {
                    [] => {}
                    [name] => app.app().set_success(s(worded(&app.ui, en("Removed {mod}."), &[("mod", name)]))),
                    names => app.app().set_success(s(worded(&app.ui, en("Removed {count} mods."), &[("count", &names.len().to_string())]))),
                }
                app.app().set_message(s(failed.join(" ")));
                app.fill_mods(None);
            },
        );
    }

    pub(super) fn wire_tidy(self: &Rc<Self>) {
        let ui = self.mods_ui();
        self.show_order();
        let me = self.clone();
        ui.on_star(move |id, on| me.star_mod(&id, on));
        let me = self.clone();
        ui.on_sort_enabled_first(move |on| {
            let saved = me.state.borrow_mut().preferences.set_enabled_mods_first(on);
            me.mods_kept(saved);
        });
        let me = self.clone();
        ui.on_sort_newest_first(move |on| {
            let saved = me.state.borrow_mut().preferences.set_newest_mods_first(on);
            me.mods_kept(saved);
        });
        let me = self.clone();
        ui.on_ask_remove(move |file| me.ask_remove_mods(&file));
        let me = self.clone();
        ui.on_remove(move || me.remove_mods());
    }
}
