//! The `[graphics]` rows as the launcher and the PengVIn menu both show them: order, choices, inheritance and warnings.

use std::sync::OnceLock;

use pengvin_core::config::{Entry, Origins, Section, Shape, Source};
use pengvin_gpu::console::Console;
use pengvin_loader::graphics_settings::{Graphics, Preset};

use crate::run::failure::Failure;
use crate::settings::{self, Resolved};

pub const NEXT_LAUNCH: &str = "Applies on next launch.";

/// Follows the name of a value a row takes from elsewhere because the open layer does not set it.
pub const INHERITED_MARK: &str = " *";

pub struct Group {
    pub title: &'static str,
    pub keys: &'static [&'static str],
}

macro_rules! groups {
    ($($title:literal: [$($name:ident),+ $(,)?]),+ $(,)?) => {
        /// The rows in the order both UIs list them.
        pub const GROUPS: &[Group] =
            &[$(Group { title: $title, keys: &[$(concat!("graphics.", stringify!($name))),+] }),+];
        /// The keys of [`GROUPS`], flat and in the same order.
        pub const KEYS: &[&str] = &[$($(concat!("graphics.", stringify!($name))),+),+];
    };
}

groups! {
    "Preset": [preset, rt_local_shadow_fix],
    "Lighting": [
        ambient_lighting_quality, lighting_quality, global_illumination_quality, reflection_quality, mirror_quality,
        subsurface_scatter_quality, alpha_transmission, scattering_volume_quality, volumetrics_lighting_quality,
        volumetrics_raymarch_quality, volumetrics_raymarch_resolution_unclamped, timecycle_quality,
    ],
    "Shadows": [
        directional_shadow_quality, local_shadow_quality, directional_screen_space_shadow_quality,
        shadow_alpha_shadow_quality, shadow_alpha_tinted_shadows, shadow_grass_shadows, shadow_long_shadows,
        shadow_particle_shadows, shadow_soft_shadows, terrain_shadow_quality, world_height_shadow_quality,
    ],
    "Ray tracing quality": [bvh_quality, rt_directional_shadows, rt_local_shadows, rt_lod_light_shadows, rt_dynamic_shadows],
    "Textures": [
        texture_quality, texture_streaming_quality, max_tex_upgrades_per_frame, manual_mip_bias,
        vehicle_max_texture_quality, weapon_max_texture_quality, pom_quality, decal_quality, tessellation,
    ],
    "World": [
        lod_scale, grass_lod, tree_quality, tree_tessellation_enabled, imposter_quality, terrain_quality,
        deepsurface_quality, vehicle_lod_bias, vehicle_hd_count, decoration_resolution_shift,
    ],
    "Characters and effects": [
        hair_quality, hair_simulation_quality, hair_gpu_memory_budget, fur_display_quality, particle_quality,
        particle_lighting_quality, damage_models_enabled,
    ],
    "Water": [
        water_lighting_quality, water_reflection_res_x, water_reflection_res_y, water_reflection_ssr,
        water_simulation_quality, water_surface_wave_sim_quality, water_tessellation_quality,
    ],
    "Image and performance": [
        motion_blur, motion_blur_limit, motion_blur_scale, sharpen_enabled, ssro_sample_count, vrs_enabled,
        transfer_queues_enabled,
    ],
}

// The settings that declare no choices: the steps a list offers, around the console presets' values.
const FLOAT_STEPS: &[(&str, &[f64])] = &[
    (
        "graphics.directional_screen_space_shadow_quality",
        &[0.0, 0.25, 0.5, 0.75, 1.0],
    ),
    ("graphics.grass_lod", &[0.5, 0.8, 1.0, 1.25, 1.5, 2.0]),
    (
        "graphics.lod_scale",
        &[0.5, 0.75, 1.0, 1.25, 1.5, 2.0, 2.5, 3.0],
    ),
    (
        "graphics.manual_mip_bias",
        &[-1.5, -1.0, -0.5, 0.0, 0.5, 1.0],
    ),
    ("graphics.motion_blur_limit", &[0.0, 4.0, 8.0, 16.0, 32.0]),
    (
        "graphics.motion_blur_scale",
        &[0.0, 0.25, 0.5, 0.75, 1.0, 1.25, 1.5, 2.0],
    ),
    ("graphics.vehicle_lod_bias", &[-1.0, -0.5, 0.0, 0.5, 1.0]),
    (
        "graphics.world_height_shadow_quality",
        &[0.0, 0.25, 0.5, 0.75, 1.0],
    ),
];
const INT_STEPS: &[(&str, &[i64])] = &[
    ("graphics.decoration_resolution_shift", &[0, 1, 2]),
    ("graphics.max_tex_upgrades_per_frame", &[1, 2, 4, 8, 16, 32]),
    ("graphics.ssro_sample_count", &[1, 2, 4, 8]),
    ("graphics.vehicle_hd_count", &[0, 1, 2, 4, 6, 8]),
    ("graphics.water_reflection_res_x", &[256, 512, 1024]),
    ("graphics.water_reflection_res_y", &[128, 256, 512]),
];

/// One entry of a row's list.
#[derive(Debug, Clone, PartialEq)]
pub struct Pick {
    /// What to write under the row's key; None removes it from the open layer.
    pub value: Option<toml::Value>,
    pub label: String,
}

#[derive(Debug, Clone)]
pub struct Row {
    /// Its value is the one the file and profile set, None where the preset decides.
    pub entry: Entry,
    /// The open layer sets the key itself.
    pub here: bool,
    /// What the base file itself sets, when a profile is open.
    pub base: Option<toml::Value>,
    /// The preset the next launch loads.
    pub preset: Preset,
    /// `title.console` is the Series S, which decides what the console preset is.
    pub series_s: bool,
    /// `dev.lod_scale`, which wins over `graphics.lod_scale`, and whether a `--set` of this run gave it.
    pub dev_lod_scale: Option<(f32, bool)>,
}

/// The rows of `resolved`, one for each of [`KEYS`] and in that order.
pub fn rows(resolved: &Resolved) -> Result<Vec<Row>, Failure> {
    let base = match &resolved.profile {
        Some(_) => settings::resolve(Some(&resolved.file), None, &[])?.entries(),
        None => Vec::new(),
    };
    let own = resolved
        .profile
        .clone()
        .map_or(Source::File, Source::Profile);
    let entries = resolved.entries();
    let settings = &resolved.settings;
    Ok(KEYS
        .iter()
        .map(|key| {
            let entry = find(&entries, key).clone();
            Row {
                here: entry.source == own,
                base: base
                    .iter()
                    .find(|entry| entry.key == *key && entry.source == Source::File)
                    .and_then(|entry| entry.value.clone()),
                preset: settings.graphics.preset,
                series_s: settings.title.console == Console::SeriesS,
                dev_lod_scale: settings.dev.lod_scale.map(|scale| (scale.get(), false)),
                entry,
            }
        })
        .collect())
}

impl Row {
    // The preset and the fix always have a value: their lists offer no removal.
    fn optional(&self) -> bool {
        !matches!(
            self.entry.key.as_str(),
            "graphics.preset" | "graphics.rt_local_shadow_fix"
        )
    }

    /// What removing the key from the open layer leaves: the base file's value, else the preset's.
    pub fn inherited(&self) -> toml::Value {
        if let Some(value) = &self.base {
            return value.clone();
        }
        let values = if self.optional() {
            under(self.preset, self.series_s)
        } else {
            defaults()
        };
        find(values, &self.entry.key)
            .value
            .clone()
            .expect("every setting has a value under every preset")
    }

    /// The list entry and field placeholder of a row the open layer does not set.
    pub fn unset_label(&self) -> String {
        format!("{}{INHERITED_MARK}", label(&self.entry, &self.inherited()))
    }

    /// Where an unset row's value comes from and what takes priority over the row; empty when neither applies.
    pub fn source_note(&self) -> String {
        let mut notes = Vec::new();
        if !self.here {
            if self.base.is_some() {
                let mark = if self.optional() { "* " } else { "" };
                notes.push(format!("{mark}From the base config."));
            } else if self.optional() {
                notes.push(format!("* From the {} preset.", self.preset_name()));
            }
        }
        let key = self.entry.key.as_str();
        match self.dev_lod_scale {
            Some((scale, set)) if key == "graphics.lod_scale" => {
                let by = if set { "--set " } else { "" };
                notes.push(format!(
                    "{by}dev.lod_scale = {scale} takes priority in the title."
                ));
            }
            // A saved pause menu value beats the preset, never an explicit [graphics] one.
            _ if self.entry.value.is_none()
                && matches!(
                    key,
                    "graphics.lod_scale" | "graphics.motion_blur" | "graphics.motion_blur_scale"
                ) =>
            {
                notes
                    .push("A value saved by the pause menu takes priority in the title.".to_owned());
            }
            _ => {}
        }
        notes.join(" ")
    }

    fn preset_name(&self) -> String {
        let named = match self.preset {
            Preset::Console if self.series_s => Preset::SeriesS,
            Preset::Console => Preset::SeriesX,
            named => named,
        };
        let value = pengvin_core::config::shown(&named).expect("a preset is a string");
        label(find(defaults(), "graphics.preset"), &value)
    }

    /// Takes a pick of the row's list: None removes the key from the open layer.
    pub fn put(&mut self, value: Option<&toml::Value>) {
        self.here = value.is_some();
        self.entry.value = match value {
            Some(value) => Some(value.clone()),
            None if self.optional() => self.base.clone(),
            None => Some(self.inherited()),
        };
    }

    /// Takes the preset row's value, after a pick there.
    pub fn follow(&mut self, preset: &toml::Value) {
        self.preset = preset
            .clone()
            .try_into()
            .expect("the preset row holds a preset");
    }

    /// The row's list and the place of the current pick in it.
    pub fn options(&self) -> (Vec<Pick>, usize) {
        let optional = self.optional();
        let current = self.entry.value.as_ref().filter(|_| self.here || !optional);
        let mut values = offered(&self.entry);
        // A number outside the steps is still listed: the inherited one to pick explicitly, the set one to keep.
        for value in [Some(&self.inherited()), current].into_iter().flatten() {
            if !values.iter().any(|listed| same(listed, value)) {
                values.push(shortest(value));
                values.sort_by(|a, b| number(a).total_cmp(&number(b)));
            }
        }
        let mut picks: Vec<Pick> = optional
            .then(|| Pick {
                value: None,
                label: self.unset_label(),
            })
            .into_iter()
            .collect();
        picks.extend(values.into_iter().map(|value| Pick {
            label: label(&self.entry, &value),
            value: Some(value),
        }));
        let chosen = current.map_or(0, |current| {
            picks
                .iter()
                .position(|pick| {
                    pick.value
                        .as_ref()
                        .is_some_and(|value| same(value, current))
                })
                .expect("the current value is listed")
        });
        (picks, chosen)
    }
}

fn find<'a>(entries: &'a [Entry], key: &str) -> &'a Entry {
    entries
        .iter()
        .find(|entry| entry.key == key)
        .expect("a graphics key is an entry")
}

fn entries_of(graphics: &Graphics) -> Vec<Entry> {
    let mut out = Vec::new();
    graphics.entries("graphics", &Origins::default(), &mut out);
    out
}

// Built once per preset: rows are redrawn far more often than a preset is picked.
fn under(preset: Preset, series_s: bool) -> &'static [Entry] {
    static UNDER: [[OnceLock<Vec<Entry>>; 2]; 5] = [const { [const { OnceLock::new() }; 2] }; 5];
    UNDER[preset as usize][usize::from(series_s)]
        .get_or_init(|| entries_of(&Graphics::preset_values(preset, series_s)))
}

fn defaults() -> &'static [Entry] {
    static DEFAULTS: OnceLock<Vec<Entry>> = OnceLock::new();
    DEFAULTS.get_or_init(|| entries_of(&Graphics::default()))
}

/// `value` of this setting as both UIs write it out.
pub fn label(entry: &Entry, value: &toml::Value) -> String {
    if let Shape::Choice { options, .. } = &entry.shape
        && let Some(option) = options.iter().find(|option| option.value == *value)
    {
        return option.label.to_owned();
    }
    match value {
        toml::Value::Boolean(true) => "On".to_owned(),
        toml::Value::Boolean(false) => "Off".to_owned(),
        toml::Value::Float(number) => (*number as f32).to_string(),
        other => other.to_string(),
    }
}

/// The warning for a value that aborted in a 4K test; `value` is the one in effect.
pub fn warning(key: &str, value: Option<&toml::Value>) -> Option<&'static str> {
    match (key, value?.as_str()?) {
        ("graphics.preset", "series_s") => {
            Some("Series S at native 4K aborted at title+0x56a2afd on this stack (1080p ran).")
        }
        ("graphics.local_shadow_quality", "ultra") => Some(
            "Ultra with the PS5 Pro preset and 38 other quality settings on Ultra aborted in a 4K test on an earlier build of this stack (title+0x2219650, GPU pool 2).",
        ),
        ("graphics.global_illumination_quality", "ultra") => Some(
            "Ultra with the PS5 Pro preset and 38 other quality settings on Ultra aborted in a 4K test on an earlier build of this stack (title+0x2473e88, transient memory).",
        ),
        ("graphics.rt_local_shadows", "high") => Some(
            "High on its own aborted in a 4K test on an earlier build of this stack (title+0x2473e88, transient memory).",
        ),
        ("graphics.rt_local_shadows", "ultra") => Some(
            "Ultra on its own aborted in a 4K test on an earlier build of this stack (title+0x2473e88, transient memory).",
        ),
        _ => None,
    }
}

fn offered(entry: &Entry) -> Vec<toml::Value> {
    let key = entry.key.as_str();
    match &entry.shape {
        Shape::Choice { options, .. } => {
            options.iter().map(|option| option.value.clone()).collect()
        }
        Shape::Switch => vec![toml::Value::Boolean(false), toml::Value::Boolean(true)],
        Shape::Text | Shape::Path | Shape::Slider { .. } => {
            let floats = FLOAT_STEPS
                .iter()
                .filter(|(at, _)| *at == key)
                .flat_map(|(_, steps)| *steps);
            let ints = INT_STEPS
                .iter()
                .filter(|(at, _)| *at == key)
                .flat_map(|(_, steps)| *steps);
            floats
                .map(|&step| toml::Value::Float(step))
                .chain(ints.map(|&step| toml::Value::Integer(step)))
                .collect()
        }
    }
}

// Settings hold f32, so a float from a resolved config only equals the written one at that width.
fn same(a: &toml::Value, b: &toml::Value) -> bool {
    match (a, b) {
        (toml::Value::Float(a), toml::Value::Float(b)) => *a as f32 == *b as f32,
        _ => a == b,
    }
}

/// A float as typed, not as its f32 widens; what both UIs write.
pub fn shortest(value: &toml::Value) -> toml::Value {
    match value {
        toml::Value::Float(number) => toml::Value::Float(
            (*number as f32)
                .to_string()
                .parse()
                .expect("a printed float parses"),
        ),
        other => other.clone(),
    }
}

fn number(value: &toml::Value) -> f64 {
    value
        .as_float()
        .or_else(|| value.as_integer().map(|number| number as f64))
        .expect("only numbers have custom values")
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::path::Path;

    use super::*;

    fn open(file: &Path, profile: Option<&str>) -> Vec<Row> {
        rows(&settings::resolve(Some(file), profile, &[]).expect("resolves")).expect("rows")
    }

    fn config(text: &str) -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().expect("a temporary folder");
        let file = dir.path().join("config.toml");
        std::fs::write(&file, text).expect("config");
        (dir, file)
    }

    fn row<'a>(rows: &'a [Row], key: &str) -> &'a Row {
        rows.iter().find(|row| row.entry.key == key).expect("a row")
    }

    fn shown(row: &Row) -> (Vec<String>, String) {
        let (picks, chosen) = row.options();
        let chosen = picks[chosen].label.clone();
        (picks.into_iter().map(|pick| pick.label).collect(), chosen)
    }

    #[test]
    fn every_graphics_setting_is_in_exactly_one_group() {
        let (_dir, file) = config("");
        let entries = settings::resolve(Some(&file), None, &[])
            .expect("resolves")
            .entries();
        let settings: Vec<&str> = entries
            .iter()
            .map(|entry| entry.key.as_str())
            .filter(|key| key.starts_with("graphics."))
            .collect();
        let grouped: BTreeSet<&str> = KEYS.iter().copied().collect();
        assert_eq!(grouped, settings.iter().copied().collect());
        assert_eq!(KEYS.len(), settings.len(), "a key is grouped twice");
        for group in GROUPS {
            assert!(
                group.keys.len() <= 12,
                "{} is longer than a menu tab holds",
                group.title
            );
        }
    }

    #[test]
    fn every_offered_value_is_written_and_read_back_as_picked() {
        let (_dir, file) = config("");
        let lists: Vec<Vec<Pick>> = open(&file, None)
            .iter()
            .map(|row| row.options().0)
            .collect();
        let longest = lists.iter().map(Vec::len).max().expect("rows");
        assert!(longest <= 16, "the menu's stepper labels stop at 16");
        for step in 0..longest {
            let changes: Vec<(&str, Option<&toml::Value>)> = KEYS
                .iter()
                .zip(&lists)
                .map(|(key, picks)| (*key, picks[step.min(picks.len() - 1)].value.as_ref()))
                .collect();
            settings::write_all(&file, None, &changes).expect("written");
            for (row, picks) in open(&file, None).iter().zip(&lists) {
                let (_, chosen) = row.options();
                assert_eq!(
                    chosen,
                    step.min(picks.len() - 1),
                    "{} at step {step}",
                    row.entry.key
                );
            }
        }
    }

    #[test]
    fn a_value_between_the_steps_keeps_its_place_in_the_list() {
        let (_dir, file) = config("[graphics]\nlod_scale = 1.35\nvehicle_hd_count = 5\n");
        let rows = open(&file, None);
        for (key, want, around) in [
            ("graphics.lod_scale", "1.35", ["1.25", "1.5"]),
            ("graphics.vehicle_hd_count", "5", ["4", "6"]),
        ] {
            let (labels, chosen) = shown(row(&rows, key));
            assert_eq!(chosen, want);
            let at = labels
                .iter()
                .position(|label| label == want)
                .expect("listed");
            assert_eq!(
                [labels[at - 1].as_str(), labels[at + 1].as_str()],
                around,
                "{key}"
            );
        }
        let (picks, chosen) = row(&rows, "graphics.lod_scale").options();
        assert_eq!(
            picks[chosen].value,
            Some(toml::Value::Float(1.35)),
            "written back as it was typed"
        );
    }

    #[test]
    fn a_profile_inherits_what_the_base_file_sets_and_the_preset_otherwise() {
        let (_dir, file) = config(
            "[graphics]\nlocal_shadow_quality = \"high\"\n[profile.p.graphics]\nlocal_shadow_quality = \"low\"\n",
        );
        let rows = open(&file, Some("p"));
        assert_eq!(shown(row(&rows, "graphics.local_shadow_quality")).1, "Low");
        let unset = row(&rows, "graphics.lighting_quality");
        assert_eq!(shown(unset).1, unset.unset_label());
        settings::write(&file, Some("p"), "graphics.local_shadow_quality", None).expect("removed");
        let rows = open(&file, Some("p"));
        let inherited = row(&rows, "graphics.local_shadow_quality");
        assert_eq!(shown(inherited).1, "High *");
        assert!(inherited.source_note().contains("base config"));
        assert_eq!(
            inherited.entry.value,
            Some(toml::Value::String("high".into()))
        );
        let mut reset = inherited.clone();
        reset.put(Some(&toml::Value::String("low".into())));
        reset.put(None);
        assert_eq!(
            (reset.options().1, &reset.entry.value),
            (0, &inherited.entry.value)
        );
        assert_eq!(
            shown(row(&open(&file, None), "graphics.local_shadow_quality")).1,
            "High"
        );
    }

    const PRESETS: [&str; 5] = ["console", "series_s", "series_x", "ps5", "ps5_pro"];

    #[test]
    fn every_unset_row_names_the_value_every_preset_gives_it() {
        for console in ["series-x", "series-s"] {
            for preset in PRESETS {
                let (_dir, file) = config(&format!(
                    "[title]\nconsole = \"{console}\"\n[graphics]\npreset = \"{preset}\"\n"
                ));
                let mut qualities = 0;
                for row in open(&file, None).iter().filter(|row| row.optional()) {
                    let at = format!("{} under {preset} on {console}", row.entry.key);
                    let (labels, chosen) = shown(row);
                    assert_eq!(chosen, labels[0], "{at}");
                    let name = chosen.strip_suffix(INHERITED_MARK).expect("marked");
                    assert!(
                        labels[1..].iter().any(|label| label == name),
                        "{at}: {name}"
                    );
                    assert!(!row.source_note().is_empty(), "{at}");
                    qualities += usize::from(labels[1..] == ["Low", "Medium", "High", "Ultra"]);
                }
                assert_eq!(
                    qualities, 41,
                    "{preset}: texture_streaming_quality among them"
                );
            }
        }
    }

    #[test]
    fn the_console_preset_takes_the_values_of_the_configured_console() {
        for (console, value, named) in [
            ("series-x", "Medium *", "Xbox Series X"),
            ("series-s", "Low *", "Xbox Series S"),
        ] {
            let (_dir, file) = config(&format!("[title]\nconsole = \"{console}\"\n"));
            let rows = open(&file, None);
            let streaming = row(&rows, "graphics.texture_streaming_quality");
            assert_eq!(streaming.unset_label(), value, "{console}");
            assert!(streaming.source_note().contains(named), "{console}");
        }
    }

    #[test]
    fn an_explicit_pick_of_the_inherited_value_stays_apart_from_it() {
        let (_dir, file) = config("");
        let mut rows = open(&file, None);
        for key in [
            "graphics.texture_streaming_quality",
            "graphics.max_tex_upgrades_per_frame",
        ] {
            let row = rows
                .iter_mut()
                .find(|row| row.entry.key == key)
                .expect("a row");
            let inherited = row.inherited();
            row.put(Some(&inherited));
            let (picks, chosen) = row.options();
            assert_eq!(picks[chosen].value, Some(inherited), "{key}");
            assert!(row.source_note().is_empty(), "{key}");
            row.put(None);
            let (picks, chosen) = row.options();
            assert_eq!(
                (chosen, &picks[0].value, &row.entry.value),
                (0, &None, &None),
                "{key}"
            );
        }
    }

    #[test]
    fn a_picked_preset_moves_every_inherited_value_and_warns_about_none() {
        let (_dir, file) = config("");
        let mut rows = open(&file, None);
        let preset = toml::Value::String("ps5_pro".to_owned());
        for row in &mut rows {
            row.follow(&preset);
        }
        let (_saved, file) = config("[graphics]\npreset = \"ps5_pro\"\n");
        for (row, saved) in rows
            .iter()
            .zip(open(&file, None))
            .filter(|(row, _)| row.optional())
        {
            assert_eq!(row.unset_label(), saved.unset_label(), "{}", row.entry.key);
            assert_eq!(warning(&row.entry.key, row.entry.value.as_ref()), None);
        }
        let rt = row(&rows, "graphics.rt_local_shadows");
        assert_eq!(
            rt.unset_label(),
            "High *",
            "the PS5 Pro preset turns them on"
        );
    }

    #[test]
    fn the_rows_under_an_older_control_say_that_it_takes_priority() {
        let (_dir, file) =
            config("[dev]\nlod_scale = 2.0\n[graphics]\nlod_scale = 1.5\nmotion_blur = false\n");
        let rows = open(&file, None);
        for (key, older, said) in [
            ("graphics.lod_scale", "dev.lod_scale", true),
            ("graphics.motion_blur", "pause menu", false),
            ("graphics.motion_blur_scale", "pause menu", true),
            ("graphics.sharpen_enabled", "pause menu", false),
        ] {
            assert_eq!(row(&rows, key).source_note().contains(older), said, "{key}");
        }
    }

    #[test]
    fn the_preset_and_the_fix_show_their_value_and_offer_no_removal() {
        let (_dir, file) = config("");
        let rows = open(&file, None);
        for (key, want) in [
            ("graphics.preset", "Console default"),
            ("graphics.rt_local_shadow_fix", "On"),
        ] {
            let row = row(&rows, key);
            assert_eq!(shown(row).1, want);
            assert!(
                row.options().0.iter().all(|pick| pick.value.is_some()),
                "{key}"
            );
        }
    }

    #[test]
    fn only_the_values_that_aborted_are_warned_about() {
        let cases = [
            ("graphics.local_shadow_quality", "ultra", true),
            ("graphics.local_shadow_quality", "high", false),
            ("graphics.global_illumination_quality", "ultra", true),
            ("graphics.global_illumination_quality", "high", false),
            ("graphics.rt_local_shadows", "ultra", true),
            ("graphics.rt_local_shadows", "high", true),
            ("graphics.rt_local_shadows", "medium", false),
            ("graphics.preset", "series_s", true),
            ("graphics.preset", "console", false),
            ("graphics.preset", "series_x", false),
            ("graphics.preset", "ps5", false),
            ("graphics.preset", "ps5_pro", false),
            ("graphics.texture_quality", "series_s", false),
        ];
        for (key, value, warned) in cases {
            let value = toml::Value::String(value.to_owned());
            assert_eq!(
                warning(key, Some(&value)).is_some(),
                warned,
                "{key} = {value}"
            );
        }
    }
}
