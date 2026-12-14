//! The `[graphics]` rows of the PengVIn menu: read from config.toml when the menu opens, saved as its other settings are.

use pengvin_core::config::{Entry, Origins, Section};
use pengvin_gpu::console::Console;
use pengvin_probe::Mutex;

use crate::graphics_ui::{self, KEYS, Pick, Row};
use crate::run::failure::Failure;
use crate::settings::{self, Settings, Written};

/// The row of `KEYS[0]`; the others follow in that order.
pub(super) const FIRST_SID: u32 = 100;

/// One row as the page draws it.
pub(super) struct MenuRow {
    pub title: String,
    pub help: String,
    pub labels: Vec<String>,
    /// The place in `labels` the row stands at.
    pub selected: usize,
    /// A `--set` of this run gives the key.
    pub pinned: bool,
}

struct Item {
    key: &'static str,
    row: Row,
    picks: Vec<Pick>,
    selected: usize,
    /// A `--set` of this run gives the key; the row then holds that value.
    pinned: bool,
}

static ROWS: Mutex<Vec<Item>> = Mutex::new(Vec::new());

/// Reads the rows again: the launcher or an editor may have written config.toml since.
pub(super) fn reload() {
    // A pick no save has reached yet would read back as the old value.
    super::config::write_back();
    let rows = match settings::written() {
        Some(written) => load(written, settings::get()).unwrap_or_else(|failure| {
            super::log(&format!(
                "graphics: no rows, config.toml does not load: {failure}"
            ));
            Vec::new()
        }),
        None => {
            super::log("graphics: no rows, no run's config.toml");
            Vec::new()
        }
    };
    if let Ok(mut held) = ROWS.lock() {
        *held = rows;
    }
}

pub(super) fn row(sid: u32) -> Option<MenuRow> {
    let at = place(sid)?;
    ROWS.lock().ok()?.get(at).map(Item::menu_row)
}

/// Picks `index` of the row's labels and queues it for the next save.
pub(super) fn choose(sid: u32, index: usize) {
    let change = place(sid).and_then(|at| pick_at(&mut ROWS.lock().ok()?, at, index));
    if let Some((key, value)) = change {
        super::config::queue(key, value);
        super::config::mark_dirty();
    }
}

/// Queues the removal of the row's key and gives the key; None for a pinned row or one that is not a graphics one.
pub(super) fn reset(sid: u32) -> Option<&'static str> {
    let at = place(sid)?;
    let pinned = settings::written().map_or(&[][..], |written| &written.pinned);
    let key = restore(&mut ROWS.lock().ok()?, pinned, at)?;
    super::config::queue::<toml::Value>(key, None);
    Some(key)
}

pub(super) fn reset_all() {
    for sid in (FIRST_SID..).take(KEYS.len()) {
        reset(sid);
    }
}

/// Picks `index` on the row at `at` and gives the change to save.
fn pick_at(
    rows: &mut [Item],
    at: usize,
    index: usize,
) -> Option<(&'static str, Option<toml::Value>)> {
    let change = rows.get_mut(at)?.choose(index)?;
    follow_preset(rows, at);
    Some(change)
}

/// After the preset row changed, every row shows what it inherits from the new preset.
fn follow_preset(rows: &mut [Item], at: usize) {
    if KEYS[at] != "graphics.preset" {
        return;
    }
    let preset = rows[at]
        .row
        .entry
        .value
        .clone()
        .expect("the preset has a value");
    for item in rows {
        item.row.follow(&preset);
        (item.picks, item.selected) = item.row.options();
    }
}

/// Moves the row at `at` to what removing its key leaves and gives the key: none if it is pinned or not loaded.
fn restore(rows: &mut [Item], pinned: &[String], at: usize) -> Option<&'static str> {
    let key = KEYS[at];
    if pinned.iter().any(|pinned| pinned == key) {
        return None;
    }
    rows.get_mut(at)?.remove();
    follow_preset(rows, at);
    Some(key)
}

fn place(sid: u32) -> Option<usize> {
    let at = usize::try_from(sid.checked_sub(FIRST_SID)?).ok()?;
    (at < KEYS.len()).then_some(at)
}

/// The rows of the run's file and profile; `booted` gives the values of the keys a `--set` pins.
fn load(written: &Written, booted: &Settings) -> Result<Vec<Item>, Failure> {
    let resolved = settings::resolve_run(&written.file, written.profile.as_deref())?;
    // Only a --set of title.console outranks the one the file gives now.
    let console_pinned = written
        .pinned
        .iter()
        .any(|pinned| pinned == "title.console");
    let series_s = console_pinned.then_some(booted.title.console == Console::SeriesS);
    let dev_pinned = written
        .pinned
        .iter()
        .any(|pinned| pinned == "dev.lod_scale");
    let dev_lod_scale = booted.dev.lod_scale.filter(|_| dev_pinned);
    let dev_lod_scale = dev_lod_scale.map(|scale| (scale.get(), true));
    let booted = entries(booted);
    let mut items: Vec<Item> = graphics_ui::rows(&resolved)?
        .into_iter()
        .zip(KEYS)
        .map(|(mut row, &key)| {
            if let Some(series_s) = series_s {
                row.series_s = series_s;
            }
            row.dev_lod_scale = dev_lod_scale.or(row.dev_lod_scale);
            let pin = written.pinned.iter().any(|pinned| pinned == key);
            let pin = pin.then(|| value_of(&booted, key)).flatten();
            // A locked row stands at what this run booted with; nothing of that is saved.
            if let Some(value) = &pin {
                row.put(Some(value));
            }
            let (picks, selected) = row.options();
            Item {
                key,
                picks,
                selected,
                pinned: pin.is_some(),
                row,
            }
        })
        .collect();
    // Unset rows take a pinned preset, not the saved one.
    follow_preset(&mut items, 0);
    Ok(items)
}

fn entries(settings: &Settings) -> Vec<Entry> {
    let mut out = Vec::new();
    settings.entries("", &Origins::default(), &mut out);
    out
}

fn value_of(entries: &[Entry], key: &str) -> Option<toml::Value> {
    entries.iter().find(|entry| entry.key == key)?.value.clone()
}

impl Item {
    fn menu_row(&self) -> MenuRow {
        let value = self.row.entry.value.as_ref();
        let warning = graphics_ui::warning(self.key, value);
        let mut help = vec![graphics_ui::NEXT_LAUNCH.to_owned()];
        help.extend(Some(self.row.source_note()).filter(|note| !note.is_empty()));
        help.extend(warning.map(str::to_owned));
        help.extend(value.filter(|_| self.pinned).map(|value| {
            format!(
                "Launch options override saved settings ({}).",
                graphics_ui::label(&self.row.entry, value)
            )
        }));
        help.push(self.row.entry.help.to_owned());
        MenuRow {
            title: self.row.entry.title.clone(),
            help: help.join("\n"),
            labels: self.picks.iter().map(|pick| pick.label.clone()).collect(),
            selected: self.selected,
            pinned: self.pinned,
        }
    }

    /// Moves the row to `index` and gives the change to save: None when pinned, there already or out of the list.
    fn choose(&mut self, index: usize) -> Option<(&'static str, Option<toml::Value>)> {
        if self.pinned || index == self.selected {
            return None;
        }
        let value = self.picks.get(index)?.value.clone();
        self.row.put(value.as_ref());
        self.selected = index;
        Some((self.key, value))
    }

    fn remove(&mut self) {
        self.row.put(None);
        self.selected = self
            .picks
            .iter()
            .position(|pick| pick.value.is_none() || pick.value == self.row.entry.value)
            .expect("the inherited value is listed");
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::settings::Flag;

    struct Tree {
        _dir: tempfile::TempDir,
        written: Written,
    }

    fn tree(text: &str, profile: Option<&str>, pinned: &[&str]) -> Tree {
        let dir = tempfile::tempdir().expect("a temporary folder");
        let file = dir.path().join("config.toml");
        std::fs::write(&file, text).expect("config.toml");
        let written = Written {
            file,
            profile: profile.map(str::to_owned),
            pinned: pinned.iter().map(|key| (*key).to_owned()).collect(),
        };
        Tree { _dir: dir, written }
    }

    fn open(tree: &Tree) -> Vec<Item> {
        load(&tree.written, &Settings::default()).expect("loads")
    }

    fn item<'a>(items: &'a mut [Item], key: &str) -> &'a mut Item {
        items
            .iter_mut()
            .find(|item| item.key == key)
            .expect("a row")
    }

    fn shown(items: &mut [Item], key: &str) -> String {
        let row = item(items, key).menu_row();
        row.labels[row.selected].clone()
    }

    fn pick(items: &mut [Item], key: &str, label: &str) -> (&'static str, Option<toml::Value>) {
        let item = item(items, key);
        let index = item
            .menu_row()
            .labels
            .iter()
            .position(|at| at == label)
            .expect("offered");
        item.choose(index).expect("a change")
    }

    fn save(tree: &Tree, changes: impl IntoIterator<Item = (&'static str, Option<toml::Value>)>) {
        let mut pending: BTreeMap<_, _> = changes.into_iter().collect();
        assert!(
            super::super::config::write_pending(Some(&tree.written), &mut pending),
            "written"
        );
    }

    fn warned(items: &mut [Item], key: &str, value: &str) -> bool {
        let warning = graphics_ui::warning(key, Some(&toml::Value::String(value.to_owned())))
            .expect("a warned value");
        item(items, key).menu_row().help.contains(warning)
    }

    #[test]
    fn a_pick_and_a_write_from_outside_both_show_on_the_next_load() {
        let tree = tree("[profile.p.graphics]\n", Some("p"), &[]);
        let mut items = open(&tree);
        let change = pick(&mut items, "graphics.local_shadow_quality", "Ultra");
        save(&tree, [change]);
        settings::write(
            &tree.written.file,
            Some("p"),
            "graphics.lighting_quality",
            Some(&"low".into()),
        )
        .expect("written");

        let mut items = open(&tree);
        assert_eq!(shown(&mut items, "graphics.local_shadow_quality"), "Ultra");
        assert_eq!(shown(&mut items, "graphics.lighting_quality"), "Low");
        let top = settings::resolve(Some(&tree.written.file), None, &[]).expect("resolves");
        assert_eq!(
            top.settings.graphics.local_shadow_quality, None,
            "the pick goes to the run's profile"
        );
    }

    #[test]
    fn a_removed_key_stands_where_the_next_load_puts_it() {
        let tree = tree(
            "[graphics]\npreset = \"ps5\"\nlocal_shadow_quality = \"high\"\n\
             [profile.p.graphics]\npreset = \"ps5_pro\"\nlocal_shadow_quality = \"low\"\n\
             rt_local_shadow_fix = false\nlighting_quality = \"ultra\"\n",
            Some("p"),
            &[],
        );
        let cases = [
            ("graphics.preset", "PS5"),
            ("graphics.local_shadow_quality", "High *"),
            ("graphics.rt_local_shadow_fix", "On"),
            ("graphics.lighting_quality", "Medium *"),
        ];
        let mut items = open(&tree);
        let mut changes = Vec::new();
        for (key, want) in cases {
            let at = KEYS.iter().position(|at| *at == key).expect("a key");
            restore(&mut items, &[], at).expect("a row");
            changes.push((key, None));
            assert_eq!(shown(&mut items, key), want, "{key} at once");
        }
        save(&tree, changes);
        let mut items = open(&tree);
        for (key, want) in cases {
            assert_eq!(shown(&mut items, key), want, "{key} after a load");
        }
    }

    fn view(items: &[Item]) -> Vec<(Vec<String>, usize, String)> {
        items
            .iter()
            .map(|item| {
                let row = item.menu_row();
                (row.labels, row.selected, row.help)
            })
            .collect()
    }

    #[test]
    fn after_a_preset_change_the_rows_are_those_the_next_load_reads() {
        const BASE: &str =
            "[graphics]\npreset = \"ps5\"\nlighting_quality = \"medium\"\n[profile.p.graphics]\n";
        let cases = [
            ("picked", BASE.to_owned(), None, Some("PS5 Pro")),
            ("reset to the console's", BASE.to_owned(), None, None),
            (
                "picked in a profile",
                BASE.to_owned(),
                Some("p"),
                Some("PS5 Pro"),
            ),
            (
                "reset to the base file's",
                format!("{BASE}preset = \"ps5_pro\"\n"),
                Some("p"),
                None,
            ),
        ];
        for (name, text, profile, label) in cases {
            let tree = tree(&text, profile, &[]);
            let mut items = open(&tree);
            let before = view(&items);
            let change = match label {
                Some(label) => {
                    let index = items[0].picks.iter().position(|pick| pick.label == label);
                    pick_at(&mut items, 0, index.expect("offered")).expect("a change")
                }
                None => (restore(&mut items, &[], 0).expect("a row"), None),
            };
            assert!(
                view(&items)[1..] != before[1..],
                "{name}: an unset row moved"
            );
            save(&tree, [change]);
            for ((at, got), want) in KEYS.iter().zip(view(&items)).zip(view(&open(&tree))) {
                assert_eq!(got, want, "{name}: {at}");
            }
        }
    }

    #[test]
    fn a_row_is_changed_only_by_another_place_in_its_list() {
        let tree = tree("", None, &[]);
        let mut items = open(&tree);
        for key in ["graphics.preset", "graphics.lighting_quality"] {
            let item = item(&mut items, key);
            let row = item.menu_row();
            assert_eq!(item.choose(row.selected), None, "{key} where it stands");
            assert_eq!(item.choose(row.labels.len()), None, "{key} past its end");
        }
    }

    #[test]
    fn every_row_waits_for_the_next_launch_and_warns_of_the_value_in_effect() {
        let tree = tree(
            "[graphics]\npreset = \"ps5_pro\"\nglobal_illumination_quality = \"ultra\"\n[profile.p.graphics]\n",
            Some("p"),
            &[],
        );
        let mut items = open(&tree);
        assert_eq!(items.len(), KEYS.len());
        assert!(
            items
                .iter()
                .all(|item| item.menu_row().help.starts_with(graphics_ui::NEXT_LAUNCH))
        );
        assert!(
            warned(&mut items, "graphics.global_illumination_quality", "ultra"),
            "inherited from the base"
        );
        assert!(!warned(
            &mut items,
            "graphics.local_shadow_quality",
            "ultra"
        ));
        assert!(
            !warned(&mut items, "graphics.rt_local_shadows", "high"),
            "the preset's own value"
        );
        pick(&mut items, "graphics.global_illumination_quality", "High");
        assert!(!warned(
            &mut items,
            "graphics.global_illumination_quality",
            "ultra"
        ));
        pick(&mut items, "graphics.local_shadow_quality", "Ultra");
        assert!(warned(&mut items, "graphics.local_shadow_quality", "ultra"));
        // A pick warns at once, before the next load.
        pick(&mut items, "graphics.preset", "Xbox Series S");
        assert!(warned(&mut items, "graphics.preset", "series_s"));
    }

    #[test]
    fn a_run_without_a_config_file_offers_every_row_and_the_first_save_writes_it() {
        let dir = tempfile::tempdir().expect("a temporary folder");
        let written = Written {
            file: dir.path().join("fresh/config.toml"),
            profile: None,
            pinned: Vec::new(),
        };
        let mut items = load(&written, &Settings::default()).expect("loads without a file");
        assert_eq!(items.len(), KEYS.len());
        let picks: Vec<_> = items
            .iter_mut()
            .map(|item| {
                let last = item.picks.len() - 1;
                let index = if item.selected == last { 0 } else { last };
                (index, item.choose(index).expect("a change"))
            })
            .collect();
        let tree = Tree { _dir: dir, written };
        save(&tree, picks.iter().map(|(_, change)| change.clone()));
        for (item, (index, (key, _))) in open(&tree).iter().zip(&picks) {
            assert_eq!(item.selected, *index, "{key}");
        }
    }

    #[test]
    fn only_a_missing_file_reads_as_the_defaults() {
        let cases = [
            ("not TOML", Some("[graphics\n"), None),
            ("a folder in its place", None, None),
            ("a profile of a file that is gone", Some(""), Some("p")),
        ];
        for (name, text, profile) in cases {
            let mut tree = tree(text.unwrap_or(""), profile, &[]);
            match (text, profile) {
                (None, _) => tree.written.file = tree._dir.path().to_path_buf(),
                (_, Some(_)) => std::fs::remove_file(&tree.written.file).expect("removed"),
                _ => {}
            }
            assert!(
                load(&tree.written, &Settings::default()).is_err(),
                "case {name}"
            );
        }
    }

    #[test]
    fn a_pinned_row_shows_this_runs_value_and_keeps_the_saved_one() {
        const TEXT: &str = "[graphics]\npreset = \"ps5\"\nsubsurface_scatter_quality = \"high\"\n\
                            local_shadow_quality = \"ultra\"\nlod_scale = 1.5\n[profile.p.graphics]\n";
        // The key, what --set gives it and the label the locked row then shows.
        let pins = [
            ("graphics.preset", "ps5_pro", "PS5 Pro"),
            ("graphics.subsurface_scatter_quality", "low", "Low"),
            ("graphics.local_shadow_quality", "low", "Low"),
            ("graphics.global_illumination_quality", "ultra", "Ultra"),
            ("graphics.lod_scale", "1.35", "1.35"),
        ];
        for profile in [None, Some("p")] {
            let tree = tree(TEXT, profile, &pins.map(|(key, ..)| key));
            let flags =
                pins.map(|(key, value, _)| Flag::set(&format!("{key}={value}")).expect("a flag"));
            let saved = || {
                let resolved = settings::resolve(Some(&tree.written.file), None, &[]);
                let all = entries(&resolved.expect("resolves").settings);
                pins.map(|(key, ..)| value_of(&all, key))
            };
            let before = saved();
            let booted = settings::resolve(Some(&tree.written.file), profile, &flags)
                .expect("resolves")
                .settings;
            let mut items = load(&tree.written, &booted).expect("loads");
            let restored: Vec<_> = (0..KEYS.len())
                .filter_map(|at| restore(&mut items, &tree.written.pinned, at))
                .collect();
            assert_eq!(restored.len(), KEYS.len() - pins.len(), "{profile:?}");
            for (key, _, want) in pins {
                assert_eq!(shown(&mut items, key), want, "{key} in {profile:?}");
                let item = item(&mut items, key);
                let row = item.menu_row();
                let note = format!("Launch options override saved settings ({want}).");
                assert!(
                    row.pinned && row.help.contains(&note),
                    "{key}: {}",
                    row.help
                );
                assert!(!row.help.contains("From the"), "{key}: {}", row.help);
                assert_eq!(item.choose(0), None, "{key} picked");
            }
            assert!(!warned(
                &mut items,
                "graphics.local_shadow_quality",
                "ultra"
            ));
            assert!(warned(
                &mut items,
                "graphics.global_illumination_quality",
                "ultra"
            ));
            // The pinned preset gives the unset rows: the saved PS5 leaves these shadows Low.
            let unset = item(&mut items, "graphics.rt_local_shadows").menu_row();
            assert_eq!(unset.labels[unset.selected], "High *", "{profile:?}");
            assert!(
                unset.help.contains("From the PS5 Pro preset"),
                "{profile:?}"
            );
            save(&tree, restored.into_iter().map(|key| (key, None)));
            assert_eq!(saved(), before, "{profile:?}");
        }
        assert_eq!(restore(&mut [], &[], 0), None, "no row is loaded");
    }

    /// The rows of a run booted with `set` over the text `booted`, read after the file became `saved`.
    fn reopened(booted: &str, set: Option<String>, saved: &str) -> (Written, Vec<Item>) {
        let tree = tree(booted, None, &[]);
        let flags: Vec<Flag> = set
            .map(|pair| Flag::set(&pair).expect("a flag"))
            .into_iter()
            .collect();
        let run = settings::resolve(Some(&tree.written.file), None, &flags).expect("resolves");
        let written = crate::run::menu_written(&run);
        std::fs::write(&tree.written.file, saved).expect("config.toml");
        let items = load(&written, &run.settings).expect("loads");
        (written, items)
    }

    #[test]
    fn the_lod_scale_row_names_the_developer_scale_that_wins_on_it() {
        let text = |scale: &str| format!("[dev]\nlod_scale = {scale}\n");
        // The --set, the scale saved at boot and since, then what the row's help says of it.
        let cases = [
            (Some("2"), "1.5", "1.5", "--set dev.lod_scale = 2 takes"),
            (Some("2"), "1.5", "3.0", "--set dev.lod_scale = 2 takes"),
            (None, "1.5", "3.0", ". dev.lod_scale = 3 takes"),
        ];
        for (set, booted, saved, want) in cases {
            let pair = set.map(|scale| format!("dev.lod_scale={scale}"));
            let (_, mut items) = reopened(&text(booted), pair, &text(saved));
            let help = item(&mut items, "graphics.lod_scale").menu_row().help;
            assert!(help.contains(want), "--set {set:?}, saved {saved}: {help}");
        }
    }

    #[test]
    fn the_console_preset_takes_a_pinned_console_and_otherwise_the_saved_one() {
        let text = |console: &str, preset: &str| {
            format!("[title]\nconsole = \"{console}\"\n[graphics]\npreset = \"{preset}\"\n")
        };
        // The --set, the console saved since boot, the preset, then the row before and after removing the preset.
        let cases = [
            (Some("series-s"), "series-x", "console", "0 *", "0 *"),
            (Some("series-x"), "series-s", "console", "2 *", "2 *"),
            (None, "series-s", "console", "0 *", "0 *"),
            (Some("series-s"), "series-x", "series_x", "2 *", "0 *"),
        ];
        for (set, saved, preset, want, removed) in cases {
            let case = format!("--set {set:?}, saved {saved}, preset {preset}");
            let set = set.map(|console| format!("title.console={console}"));
            let (booted, saved) = (text("series-x", preset), text(saved, preset));
            let (written, mut items) = reopened(&booted, set, &saved);
            assert_eq!(
                shown(&mut items, "graphics.vehicle_hd_count"),
                want,
                "{case}"
            );
            restore(&mut items, &written.pinned, 0).expect("the preset is not pinned");
            assert_eq!(
                shown(&mut items, "graphics.vehicle_hd_count"),
                removed,
                "{case}"
            );
        }
    }
}
