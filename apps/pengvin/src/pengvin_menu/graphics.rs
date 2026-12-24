//! The `[graphics]` rows of the PengVIn menu: read from config.toml when the menu opens, saved as its other settings are.

use pengvin_core::config::{Entry, Origins, Section};
use pengvin_probe::Mutex;

use crate::graphics_ui::{self, KEYS, Pick, Row};
use pengvin_game::graphics_settings::Preset;
use crate::run::failure::Failure;
use crate::settings::{self, Settings, Written};

/// The row of `KEYS[0]`; the others follow in that order.
pub(super) const FIRST_SID: u32 = 100;

pub(super) const PINNED_NOTE: &str = "Launch options override saved settings.";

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

/// The title shows this panel when a row gains focus. Use plain text in its own font.
pub(super) fn impact_help(key: &str, native: &str) -> Option<String> {
    use super::shared;

    let impact = graphics_ui::impact::lookup(key)?;
    // The camera descriptions include this run's measured field of view.
    let visual = if shared::FOV.contains(&key) {
        native
    } else {
        impact.visual
    };
    let mut help = format!("[i] {visual}\n{}", impact.performance);
    // Keep instructions specific to the picker or slider alongside the shared tradeoff.
    if matches!(
        key,
        shared::FRAME_INTERVAL
            | shared::UPSCALER
            | shared::FSR4_MODEL
            | shared::DLSS_PRESET
            | shared::FRAME_GENERATION
            | "display.hdr_peak"
            | "display.hdr_ui_white"
    ) {
        help.push('\n');
        help.push_str(native);
    }
    Some(help)
}

enum Field {
    Graphics(Row),
    Direct { entry: Entry, inherited: Option<toml::Value> },
}

struct Item {
    key: &'static str,
    field: Field,
    launch: Option<LaunchValues>,
    picks: Vec<Pick>,
    selected: usize,
    /// A `--set` of this run gives the key; the row then holds that value.
    pinned: bool,
}

/// Ignore both an edit undone on this page and a previously deferred change put back to the running value.
struct LaunchValues {
    opened: Option<toml::Value>,
    running: Option<toml::Value>,
}

struct Page {
    items: Vec<Item>,
    asked: Option<usize>,
}

static PAGE: Mutex<Page> = Mutex::new(Page { items: Vec::new(), asked: None });

/// The settings the launcher shows that the pause menu has no row of its own for. Their rows follow the graphics
/// ones, from `FIRST_SID + KEYS.len()`.
pub(super) fn listed() -> &'static [&'static str] {
    static LISTED: std::sync::OnceLock<Vec<&'static str>> = std::sync::OnceLock::new();
    LISTED.get_or_init(|| {
        let rows = settings::layout::sections().flatten();
        rows.filter(|row| row.ui == settings::layout::Ui::Both && !super::page::placed(row.key)).map(|row| row.key).collect()
    })
}

pub(super) fn listed_sid(key: &str) -> Option<u32> {
    let at = listed().iter().position(|&listed| listed == key)?;
    Some(FIRST_SID + (KEYS.len() + at) as u32)
}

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
    if let Ok(mut page) = PAGE.lock() {
        *page = Page { items: rows, asked: None };
    }
}

pub(super) fn needs_restart() -> bool {
    PAGE.lock().is_ok_and(|page| page.items.iter().any(Item::needs_restart))
}

pub(super) fn row(sid: u32) -> Option<MenuRow> {
    let at = sid.checked_sub(FIRST_SID)? as usize;
    PAGE.lock().ok()?.items.get(at).map(Item::menu_row)
}

pub(super) fn choose(sid: u32, index: usize) {
    let Some(at) = sid.checked_sub(FIRST_SID) else { return };
    let Ok(mut page) = PAGE.lock() else { return };
    if at == 0 {
        if !page.items.first().is_some_and(|item| !item.pinned && index < item.picks.len()) {
            return;
        }
        page.asked = Some(index);
        drop(page);
        super::menu::push_preset_confirm_modal();
        return;
    }
    let Some((key, value)) = pick_at(&mut page.items, at as usize, index) else { return };
    drop(page);
    apply_live(key, value.as_ref());
    super::config::queue(key, value);
}

pub(super) fn answer_preset(confirmed: bool) {
    let fill = PAGE.lock().ok().and_then(|mut page| {
        let index = page.asked.take().filter(|_| confirmed)?;
        fill_preset(&mut page.items, index)
    });
    if let Some(fill) = fill {
        for (key, value) in &fill {
            if super::config::pinned(key) {
                continue;
            }
            match *key {
                "graphics.lod_scale" => super::config::draft::set_lod_scale(number(value)),
                "graphics.grass_lod" => super::config::draft::set_grass_lod(number(value)),
                "graphics.motion_blur" => super::config::draft::set_motion_blur(value.as_bool().unwrap_or(true)),
                "graphics.motion_blur_scale" => super::config::draft::set_motion_blur_scale(number(value)),
                _ => {}
            }
        }
        super::log(&format!("graphics: preset applied, {} settings set", fill.len()));
        for (key, value) in fill {
            super::config::queue(key, Some(value));
        }
    }
    super::page::show_tab_in_place();
}

pub(super) fn sync_slider(sid: u32, reset: bool) {
    use super::config::draft::{self, ids::*};
    let (key, value) = match sid {
        SID_LOD => ("graphics.lod_scale", toml::Value::Float(draft::lod_scale().into())),
        SID_GRASS => ("graphics.grass_lod", toml::Value::Float(draft::grass_lod().into())),
        SID_MBLUR => ("graphics.motion_blur", toml::Value::Boolean(draft::motion_blur())),
        SID_MBLUR_SCALE => ("graphics.motion_blur_scale", toml::Value::Float(draft::motion_blur_scale().into())),
        _ => return,
    };
    let Ok(mut page) = PAGE.lock() else { return };
    let Some(item) = page.items.iter_mut().find(|item| item.key == key && !item.pinned) else { return };
    item.put((!reset).then_some(&graphics_ui::shortest(&value)));
    refresh(&mut page.items, false);
}

fn number(value: &toml::Value) -> f32 {
    value.as_float().or_else(|| value.as_integer().map(|n| n as f64)).unwrap_or(1.0) as f32
}

/// Sets the preset at `index` of its row's list and every row to the value it gives; gives the writes.
fn fill_preset(rows: &mut [Item], index: usize) -> Option<Vec<(&'static str, toml::Value)>> {
    let preset: Preset = rows.first().filter(|row| !row.pinned)?.picks.get(index)?.value.clone()?.try_into().ok()?;
    let fill = graphics_ui::preset_fill(preset);
    for (item, (_, value)) in rows.iter_mut().zip(&fill) {
        if !item.pinned {
            item.put(Some(value));
        }
    }
    refresh(rows, true);
    Some(fill)
}

/// What a row that changes live runs with since its last change, by key.
static APPLIED: Mutex<std::collections::BTreeMap<&'static str, Option<toml::Value>>> =
    Mutex::new(std::collections::BTreeMap::new());

/// The value `key` runs with, where a live change of this run gave it one.
pub(super) fn applied(key: &str) -> Option<Option<toml::Value>> {
    APPLIED.lock().ok()?.get(key).cloned()
}

pub(super) fn apply_live(key: &'static str, value: Option<&toml::Value>) {
    if key == "display.hud_placement" || key.starts_with("input.buttons.") {
        if let Ok(mut applied) = APPLIED.lock() {
            applied.insert(key, value.cloned());
        }
    }
    if key == "display.hud_placement" {
        pengvin_game::ultrawide::center_hud(value.and_then(toml::Value::as_str) == Some("centered"));
    }
    if let Some((from, to)) = settings::button_pair(key, value) {
        rico::pad::layout::set(from, to);
        pengvin_game::pad_effects::follow_button_layout();
    }
}

pub(super) fn reset(sid: u32) -> Option<&'static str> {
    let at = sid.checked_sub(FIRST_SID)? as usize;
    let mut page = PAGE.lock().ok()?;
    let key = restore(&mut page.items, at)?;
    let value = page.items[at].entry().value.clone();
    drop(page);
    apply_live(key, value.as_ref());
    super::config::queue::<toml::Value>(key, None);
    Some(key)
}

fn pick_at(rows: &mut [Item], at: usize, index: usize) -> Option<(&'static str, Option<toml::Value>)> {
    let change = rows.get_mut(at)?.choose(index)?;
    if at < KEYS.len() {
        refresh(rows, at == 0);
    }
    Some(change)
}

fn refresh(rows: &mut [Item], preset_changed: bool) {
    if preset_changed && let Some(preset) = rows.first().and_then(|item| item.entry().value.clone()) {
        for row in rows.iter_mut().filter_map(Item::graphics) {
            row.follow(&preset);
        }
    }
    graphics_ui::mark_custom(rows.iter_mut().filter_map(Item::graphics));
    for item in rows {
        if let Field::Graphics(row) = &item.field {
            (item.picks, item.selected) = options(row);
        }
    }
}

/// The row's list minus the set copy of its unset value, unless selected: a preset pick overwrites both anyway.
fn options(row: &Row) -> (Vec<Pick>, usize) {
    let (mut picks, mut selected) = row.options();
    if picks.first().is_some_and(|pick| pick.value.is_none()) {
        let inherited = row.inherited();
        if let Some(at) = picks
            .iter()
            .position(|pick| pick.value.as_ref().is_some_and(|value| graphics_ui::same(value, &inherited)))
            .filter(|&at| at != selected)
        {
            picks.remove(at);
            selected -= usize::from(selected > at);
        }
    }
    (picks, selected)
}

fn restore(rows: &mut [Item], at: usize) -> Option<&'static str> {
    let item = rows.get_mut(at).filter(|item| !item.pinned)?;
    let key = item.key;
    match &mut item.field {
        Field::Direct { entry, inherited } => {
            entry.value.clone_from(inherited);
            (item.picks, item.selected) = graphics_ui::menu_options(entry);
        }
        Field::Graphics(row) => {
            row.put(None);
            refresh(rows, at == 0);
        }
    }
    Some(key)
}

fn load(written: &Written, booted: &Settings) -> Result<Vec<Item>, Failure> {
    let mut resolved = settings::resolve_run(&written.file, written.profile.as_deref())?;
    let pinned = |key: &str| written.pinned.iter().any(|pin| pin == key);
    if pinned("title.console") {
        resolved.settings.title.console = booted.title.console;
        if matches!(resolved.origins.of("graphics.preset"), pengvin_core::config::Source::Default) {
            resolved.settings.graphics.preset = settings::console_preset(booted.title.console);
        }
    }
    let mut values = resolved.values();
    if !written.pinned.is_empty() {
        let booted = entries(booted);
        for entry in values.current.iter_mut().filter(|entry| pinned(&entry.key)) {
            entry.value = value_of(&booted, &entry.key);
        }
    }
    let mut items: Vec<_> = graphics_ui::rows(&resolved, &values).into_iter().zip(KEYS).map(|(mut row, &key)| {
        row.here |= pinned(key);
        Item { key, field: Field::Graphics(row), launch: None, pinned: pinned(key), picks: Vec::new(), selected: 0 }
    }).collect();
    refresh(&mut items, true);
    for &key in listed() {
        let entry = values.current.iter().find(|entry| entry.key == key).expect("a menu key is a setting").clone();
        let inherited = value_of(&values.inherited, key);
        let (picks, selected) = graphics_ui::menu_options(&entry);
        items.push(Item { key, field: Field::Direct { entry, inherited }, launch: None, picks, selected, pinned: pinned(key) });
    }
    let running = entries(booted);
    let preset = graphics_ui::preset_fill(booted.graphics.preset);
    for (at, item) in items.iter_mut().enumerate() {
        if !item.pinned && graphics_ui::next_launch(item.key) {
            // A graphics row the run left unset booted with its preset's value.
            let running = value_of(&running, item.key).or_else(|| preset.get(at).map(|(_, value)| value.clone()));
            item.launch = Some(LaunchValues { opened: item.value(), running });
        }
    }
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
    fn value(&self) -> Option<toml::Value> {
        match &self.field {
            Field::Graphics(row) => Some(row.entry.value.clone().unwrap_or_else(|| row.inherited())),
            Field::Direct { entry, .. } => entry.value.clone(),
        }
    }

    fn needs_restart(&self) -> bool {
        let same = |a: &Option<toml::Value>, b: &Option<toml::Value>| match (a, b) {
            (Some(a), Some(b)) => graphics_ui::same(a, b),
            (a, b) => a == b,
        };
        self.launch.as_ref().is_some_and(|launch| {
            let picked = self.value();
            !same(&picked, &launch.opened) && !same(&picked, &launch.running)
        })
    }

    fn entry(&self) -> &Entry {
        match &self.field {
            Field::Graphics(row) => &row.entry,
            Field::Direct { entry, .. } => entry,
        }
    }

    fn graphics(&mut self) -> Option<&mut Row> {
        match &mut self.field {
            Field::Graphics(row) => Some(row),
            Field::Direct { .. } => None,
        }
    }

    fn put(&mut self, value: Option<&toml::Value>) {
        match &mut self.field {
            Field::Graphics(row) => row.put(value),
            Field::Direct { entry, .. } => entry.value = value.cloned(),
        }
    }

    fn menu_row(&self) -> MenuRow {
        let entry = self.entry();
        let value = entry.value.as_ref();
        let mut help =
            vec![impact_help(self.key, entry.help).unwrap_or_else(|| entry.help.to_owned())];
        if let Field::Graphics(row) = &self.field {
            help.push(row.source_note());
            help.extend(graphics_ui::warning(self.key, value).map(str::to_owned));
            if self.pinned && let Some(value) = value {
                help.push(format!("Launch options override saved settings ({}).", graphics_ui::label(entry, value)));
            }
        } else {
            if let Some((_, to)) = settings::button_pair(self.key, value) {
                help.push(settings::button_line(&entry.title, to, &self.picks[self.selected].label));
            }
            if self.pinned {
                help.push(PINNED_NOTE.to_owned());
            }
        }
        if graphics_ui::next_launch(self.key) {
            help.push(graphics_ui::NEXT_LAUNCH.to_owned());
        }
        help.retain(|line| !line.is_empty());
        MenuRow {
            title: entry.title.clone(),
            help: help.join("\n"),
            labels: self.picks.iter().map(|pick| pick.label.clone()).collect(),
            selected: self.selected,
            pinned: self.pinned,
        }
    }

    fn choose(&mut self, index: usize) -> Option<(&'static str, Option<toml::Value>)> {
        if self.pinned || index == self.selected {
            return None;
        }
        let value = self.picks.get(index)?.value.clone();
        self.put(value.as_ref());
        self.selected = index;
        Some((self.key, value))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::settings::Flag;
    use pengvin_game::graphics_settings::Graphics;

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
    fn a_row_lists_the_inherited_value_once_unless_it_is_set_to_it() {
        let cases = [("", "Medium *", false), ("sun_shadow_quality = \"medium\"\n", "Medium", true)];
        for (set, want, listed_twice) in cases {
            let tree = tree(&format!("[graphics]\npreset = \"series_x\"\n{set}"), None, &[]);
            let row = item(&mut open(&tree), "graphics.sun_shadow_quality").menu_row();
            assert_eq!(row.labels[row.selected], want, "{set:?}");
            assert_eq!(row.labels.iter().any(|label| label == "Medium"), listed_twice, "{set:?}: {:?}", row.labels);
        }
    }

    #[test]
    fn series_x_sun_settings_are_saved_for_the_next_boot_only() {
        let tree = tree("[graphics]\npreset = \"series_x\"\n", None, &[]);
        let resolve = || settings::resolve(Some(&tree.written.file), None, &[]).unwrap().settings.graphics;
        let boot = resolve();
        let mut rows = open(&tree);
        let sun = "graphics.sun_shadow_quality";
        let long = "graphics.shadow_long_shadows";
        assert_eq!(shown(&mut rows, sun), "Medium *");
        assert_eq!(shown(&mut rows, long), "Off *");
        save(&tree, [pick(&mut rows, sun, "High"), pick(&mut rows, long, "On")]);
        assert!(!crate::shadows::Preset::from_graphics(&boot).needs_hooks());
        assert!(!boot.needs_larger_pools());
        let next = resolve();
        assert!(crate::shadows::Preset::from_graphics(&next).needs_hooks());
        assert_eq!(next.shadow_long_shadows, Some(true));
        assert_eq!(shown(&mut open(&tree), sun), "High");
        save(&tree, [pick(&mut rows, long, "Off *")]);
        assert!(resolve().needs_larger_pools(), "High still needs the larger atlas");
        save(&tree, [pick(&mut rows, sun, "Medium *")]);
        assert!(!resolve().needs_larger_pools());
    }

    #[test]
    fn only_a_new_deferred_graphics_value_needs_a_restart() {
        let tree = tree("[graphics]\npreset = \"series_x\"\n", None, &[]);
        let boot = settings::resolve_run(&tree.written.file, None).unwrap().settings;
        let mut rows = load(&tree.written, &boot).unwrap();
        let sun = "graphics.sun_shadow_quality";

        item(&mut rows, "graphics.lod_scale").put(Some(&0.75.into()));
        refresh(&mut rows, false);
        assert!(!rows.iter().any(Item::needs_restart), "a live slider can mark the preset custom");
        let high = pick(&mut rows, sun, "High");
        assert!(rows.iter().any(Item::needs_restart));
        pick(&mut rows, sun, "Medium *");
        assert!(!rows.iter().any(Item::needs_restart), "undone before leaving the page");

        save(&tree, [high]);
        let mut rows = load(&tree.written, &boot).unwrap();
        assert!(!rows.iter().any(Item::needs_restart), "already saved for next launch");
        pick(&mut rows, sun, "Medium *");
        assert!(!rows.iter().any(Item::needs_restart), "returned to the boot preset");
    }

    #[test]
    fn a_window_backend_change_only_prompts_while_it_is_pending() {
        let tree = tree("", None, &[]);
        let mut rows = open(&tree);
        let row = item(&mut rows, "display.window_system");
        let saved = row.selected;

        row.choose((saved + 1) % row.picks.len()).expect("a change");
        assert!(row.needs_restart());
        row.choose(saved).expect("a change");
        assert!(!row.needs_restart());
    }

    #[test]
    fn a_listed_row_offers_its_values_and_stands_at_the_saved_one() {
        let tree = tree("[audio]\nmute = true\n[display]\nrender_scale = 0.7\n", None, &[]);
        let rows = open(&tree);
        let shown = |key: &str| {
            let row = rows.iter().find(|row| row.key == key).expect("a row").menu_row();
            assert!(row.labels.len() >= 2, "{key}: {:?}", row.labels);
            row.labels[row.selected].clone()
        };
        assert_eq!(shown("audio.mute"), "On");
        assert_eq!(shown("display.render_scale"), "70%", "a value off the steps is a step of its own");
        let scale = rows.iter().find(|row| row.key == "display.render_scale").expect("a row").menu_row();
        assert_eq!(scale.labels[scale.selected - 1..=scale.selected + 1], ["67%", "70%", "75%"]);
        assert_eq!(shown("display.hdr_peak"), "Auto", "unset: the display's own");
        assert_eq!(shown("display.frame_latency"), "1");
    }

    #[test]
    fn a_confirmed_preset_sets_every_row_and_saves_each() {
        let tree = tree("[graphics]\npreset = \"ps5\"\nlocal_shadow_quality = \"low\"\n", None, &[]);
        let mut items = open(&tree);
        assert_eq!(shown(&mut items, "graphics.preset"), "Custom PS5");
        let index = item(&mut items, "graphics.preset").menu_row().labels.iter().position(|at| at == "Xbox Series S").expect("offered");
        let fill = fill_preset(&mut items, index).expect("filled");
        assert_eq!(fill.len(), KEYS.len());
        assert_eq!(shown(&mut items, "graphics.preset"), "Xbox Series S");
        assert_eq!(shown(&mut items, "graphics.local_shadow_quality"), "Low");
        assert_eq!(shown(&mut items, "graphics.vehicle_hd_count"), "0");
        save(&tree, fill.into_iter().map(|(key, value)| (key, Some(value))));
        let next = settings::resolve(Some(&tree.written.file), None, &[]).expect("resolves").settings.graphics;
        assert_eq!(next.fields(), Graphics::preset_values(Preset::SeriesS).fields(), "the next launch reads the preset's values");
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
             lighting_quality = \"ultra\"\n",
            Some("p"),
            &[],
        );
        // The preset goes last: until the other two go, their values make it custom.
        let cases = [
            ("graphics.local_shadow_quality", "High *"),
            ("graphics.lighting_quality", "Medium *"),
            ("graphics.preset", "PS5"),
        ];
        let mut items = open(&tree);
        let mut changes = Vec::new();
        for (key, want) in cases {
            let at = KEYS.iter().position(|at| *at == key).expect("a key");
            restore(&mut items, at).expect("a row");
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
                None => (restore(&mut items, 0).expect("a row"), None),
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
    fn only_deferred_rows_show_the_next_launch_note() {
        let tree = tree(
            "[graphics]\npreset = \"ps5_pro\"\nglobal_illumination_quality = \"ultra\"\n[profile.p.graphics]\n",
            Some("p"),
            &[],
        );
        let mut items = open(&tree);
        assert_eq!(items.len(), KEYS.len() + listed().len());
        for item in &items {
            let key = item.key;
            let help = item.menu_row().help;
            if let Some(impact) = graphics_ui::impact::lookup(key) {
                assert!(
                    help.contains(impact.visual) && help.contains(impact.performance),
                    "{key}"
                );
            } else {
                assert!(
                    !key.starts_with("graphics.") && !key.starts_with("display."),
                    "missing help for {key}"
                );
                assert!(help.starts_with(item.entry().help), "{key}");
            }
            assert_eq!(
                help.ends_with(graphics_ui::NEXT_LAUNCH),
                graphics_ui::next_launch(key),
                "{key}"
            );
        }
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
        pick(&mut items, "graphics.local_shadow_quality", "High");
        assert!(!warned(&mut items, "graphics.local_shadow_quality", "ultra"));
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
        assert_eq!(items.len(), KEYS.len() + listed().len());
        let picks: Vec<_> = items
            .iter_mut()
            .map(|item| {
                let last = item.picks.len() - 1;
                let index = if item.selected == last { 0 } else { last };
                let label = item.picks[index].label.clone();
                (label, item.choose(index).expect("a change"))
            })
            .collect();
        let tree = Tree { _dir: dir, written };
        save(&tree, picks.iter().map(|(_, change)| change.clone()));
        for (item, (label, (key, _))) in open(&tree).iter_mut().zip(&picks) {
            let row = item.menu_row();
            assert_eq!(row.labels[row.selected].trim_start_matches("Custom "), label, "{key}");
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
            ("graphics.lod_scale", "1.35", "135%"),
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
                .filter_map(|at| restore(&mut items, at))
                .collect();
            assert_eq!(restored.len(), KEYS.len() - pins.len(), "{profile:?}");
            for (key, _, want) in pins {
                // The pinned rows differ from the PS5 Pro preset.
                let shown_as = if key == "graphics.preset" { format!("Custom {want}") } else { want.to_owned() };
                assert_eq!(shown(&mut items, key), shown_as, "{key} in {profile:?}");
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
        assert_eq!(restore(&mut [], 0), None, "no row is loaded");
    }

    /// The rows of a run booted with `set` over the text `booted`, read after the file became `saved`.
    fn reopened(booted: &str, set: Option<String>, saved: &str) -> (Written, Vec<Item>) {
        let tree = tree(booted, None, &[]);
        let flags: Vec<Flag> = set
            .map(|pair| Flag::set(&pair).expect("a flag"))
            .into_iter()
            .collect();
        let run = settings::resolve(Some(&tree.written.file), None, &flags).expect("resolves");
        let written = run.written();
        std::fs::write(&tree.written.file, saved).expect("config.toml");
        let items = load(&written, &run.settings).expect("loads");
        (written, items)
    }

    #[test]
    fn the_console_preset_takes_a_pinned_console_and_otherwise_the_saved_one() {
        let text = |console: &str, preset: &str| {
            let preset = if preset.is_empty() { String::new() } else { format!("[graphics]\npreset = \"{preset}\"\n") };
            format!("[title]\nconsole = \"{console}\"\n{preset}")
        };
        // The --set, the console saved since boot, the preset, then the row before and after removing the preset.
        let cases = [
            (Some("series-s"), "series-x", "", "0 *", "0 *"),
            (Some("series-x"), "series-s", "", "2 *", "2 *"),
            (None, "series-s", "", "0 *", "0 *"),
            (None, "series-x", "console", "2 *", "2 *"),
            (Some("series-s"), "series-x", "series_x", "2 *", "0 *"),
        ];
        for (set, saved, preset, want, removed) in cases {
            let case = format!("--set {set:?}, saved {saved}, preset {preset}");
            let set = set.map(|console| format!("title.console={console}"));
            let (booted, saved) = (text("series-x", preset), text(saved, preset));
            let (_, mut items) = reopened(&booted, set, &saved);
            assert_eq!(
                shown(&mut items, "graphics.vehicle_hd_count"),
                want,
                "{case}"
            );
            restore(&mut items, 0).expect("the preset is not pinned");
            assert_eq!(
                shown(&mut items, "graphics.vehicle_hd_count"),
                removed,
                "{case}"
            );
        }
    }
}
