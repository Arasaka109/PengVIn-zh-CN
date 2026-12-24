//! Where each setting shows, in the launcher and in the pause menu: its group, its section, whether the pause menu
//! offers it, and whether a change applies at once or at the next launch. Both UIs read this table and nothing else
//! places a setting, so a key sits in the same group and section in both.

use crate::graphics_ui;

/// Where a setting can be changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ui {
    /// The launcher and the pause menu.
    Both,
    /// The launcher only: a path, a text or a setting read before the title starts.
    Launcher,
    /// Neither: set in config.toml by hand, or by another page of the launcher.
    Hidden,
}

/// When a change reaches the title.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Applies {
    Live,
    NextLaunch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Row {
    pub key: &'static str,
    pub group: &'static str,
    pub section: &'static str,
    pub ui: Ui,
    pub applies: Applies,
    /// Shown only with "Show advanced" on: the title's own graphics settings past its preset.
    pub advanced: bool,
}

/// The groups, in the order both UIs list them. The pause menu shows the first five as tabs.
pub const GROUPS: &[&str] = &["General", "Display", "Graphics", "Input", "Overlays", "System", "Discord", "Paths"];

use Applies::{Live, NextLaunch};
use Ui::{Both, Hidden, Launcher};

macro_rules! rows {
    ($($group:literal { $($section:literal: [$($key:literal $ui:ident $applies:ident),+ $(,)?]),+ $(,)? })+) => {
        const TABLE: &[Row] = &[$($($(Row { key: $key, group: $group, section: $section, ui: $ui, applies: $applies, advanced: false }),+),+),+];
    };
}

rows! {
    "General" {
        "Title": [
            "game" Launcher NextLaunch,
            "audio.mute" Both NextLaunch,
            "audio.speakers" Both NextLaunch,
            "title.skip_bink" Both NextLaunch,
            "title.skip_press_play" Launcher NextLaunch,
            "title.add_ons" Both NextLaunch,
            "title.first_person" Both NextLaunch,
            "title.fast_simulation" Both NextLaunch,
            "title.fast_lighting" Both NextLaunch,
            "title.splash" Both NextLaunch,
            "title.menu" Launcher NextLaunch,
        ],
        // On the launcher's Mods page.
        "Mods": [
            "title.mods" Hidden NextLaunch,
        ],
        "Shaders": [
            "run.precompile" Launcher NextLaunch,
            "run.shader_cache" Launcher NextLaunch,
            "run.warm_objects" Both NextLaunch,
            "run.rdna1_spread_slots" Hidden NextLaunch,
            "run.adaptive_stock" Hidden NextLaunch,
            "run.rdna1_parallel_regions" Hidden NextLaunch,
            "run.rdna1_box_unroll" Hidden NextLaunch,
            "run.rdna1_box_keys" Hidden NextLaunch,
            "run.rdna1_reuse_batches" Hidden NextLaunch,
            "run.rdna1_stream_pushes" Hidden NextLaunch,
            "run.rdna1_compact_streams" Hidden NextLaunch,
            "display.fast_shaders" Both NextLaunch,
        ],
    }
    "Display" {
        "Window": [
            "display.fullscreen" Both Live,
            "display.aspect_ratio" Both Live,
            "display.output" Both Live,
            "display.monitor" Launcher NextLaunch,
            "display.window_system" Both NextLaunch,
            "display.frame_interval" Both Live,
            "display.vsync" Both Live,
            "display.frame_start" Both Live,
            "display.frame_warp" Launcher NextLaunch,
            "display.frame_latency" Both NextLaunch,
        ],
        "Picture": [
            "display.gamma" Both Live,
        ],
        "Camera and HUD": [
            "display.fov_third_person_foot" Both Live,
            "display.fov_third_person_vehicle" Both Live,
            "display.fov_first_person_foot" Both Live,
            "display.fov_first_person_vehicle" Both Live,
            "display.hud_scale" Both Live,
            "display.hud_placement" Both Live,
            "display.minimap_zoom" Both Live,
        ],
        "HDR": [
            "display.hdr" Both NextLaunch,
            "display.hdr_peak" Both NextLaunch,
            "display.hdr_ui_white" Both NextLaunch,
        ],
    }
    "Graphics" {
        "Upscaling": [
            "display.upscaler" Both Live,
            "display.upscaler_quality" Both Live,
            "display.render_scale" Both NextLaunch,
            "display.fsr4_model" Both Live,
            "display.fsr_sharpness" Both Live,
            "display.dlss_preset" Both Live,
            "display.ray_reconstruction" Both NextLaunch,
            "display.ray_regeneration" Launcher NextLaunch,
            "display.full_regeneration" Launcher NextLaunch,
            "display.anti_aliasing" Both Live,
        ],
        "Neural rendering": [
            "display.neural_rendering" Both Live,
            "display.neural_model" Both NextLaunch,
            "display.neural_style" Both Live,
            "display.neural_style_grade" Both Live,
            "display.neural_grade_acceleration" Both Live,
            "display.neural_intensity" Both Live,
            "display.neural_local_tone" Both Live,
            "display.neural_local_structure" Both Live,
            "display.neural_automatic_mask" Both Live,
            "display.neural_skin_linked" Both Live,
            "display.neural_skin_structure" Both Live,
            "display.neural_seed_fixed" Both Live,
            "display.neural_pre_history" Both Live,
            "display.neural_history_f16" Both Live,
            "display.neural_history_strength" Both Live,
        ],
        "Frame generation": [
            "display.frame_generation" Both Live,
            "display.frame_generation_frames" Both Live,
            "display.frame_generation_guard" Launcher NextLaunch,
            "display.xefg_async" Both Live,
            "display.fsr_paced" Launcher NextLaunch,
            "display.fsr_motion" Launcher NextLaunch,
            "display.fsr_graphics_present" Launcher NextLaunch,
            "display.mfg_lean" Launcher NextLaunch,
            "display.mfg_decisive" Launcher NextLaunch,
            "display.refresh_slots" Both Live,
        ],
        "Ray tracing": [
            "display.load_ray_tracing" Both NextLaunch,
            "display.ray_tracing" Both Live,
            "display.ray_traced_reflections" Both Live,
            "display.ray_traced_lighting" Both Live,
            "display.ray_traced_shadows" Both Live,
            "display.full_reflections" Launcher NextLaunch,
            "display.radiance_cache" Launcher NextLaunch,
        ],
        "Detail": [
            "display.texture_detail" Both Live,
            "graphics.lod_scale" Both Live,
            "graphics.grass_lod" Both Live,
            "display.tree_lod_distance" Both Live,
            "display.small_objects" Both Live,
        ],
        "Effects": [
            "graphics.motion_blur" Both Live,
            "graphics.motion_blur_scale" Both Live,
            "display.vignette" Both Live,
            "display.depth_of_field" Both Live,
            "display.heat_haze" Both Live,
            "display.colour_filter" Both Live,
        ],
        "Advanced": [
            "display.advanced_graphics" Both Live,
        ],
    }
    "Input" {
        "Controls": [
            "input.keyboard_mouse" Both NextLaunch,
            "input.keyboard_to_title" Hidden NextLaunch,
            "input.key_binds" Launcher NextLaunch,
            "input.phone_walk" Both Live,
            "input.mark_key" Launcher NextLaunch,
            "input.style" Hidden NextLaunch,
        ],
        "Mouse": [
            "input.mouse_sensitivity" Both NextLaunch,
            "input.mouse_aim_sensitivity" Both NextLaunch,
            "input.mouse_tune" Launcher NextLaunch,
            "input.mouse_capture" Hidden NextLaunch,
        ],
        "Controller": [
            "input.adaptive_triggers" Both Live,
            "input.trigger_strength" Both Live,
            "input.rumble_strength" Both Live,
            "input.haptics_strength" Both Live,
            "audio.controller_speaker" Both Live,
            "input.light_bar_color" Both Live,
            "input.light_bar_level" Both Live,
            "input.light_bar_brightness" Both Live,
            "input.controller_icons" Launcher NextLaunch,
            "input.background_gamepad" Both NextLaunch,
        ],
        "Controller buttons": [
            "input.buttons.a" Both Live,
            "input.buttons.b" Both Live,
            "input.buttons.x" Both Live,
            "input.buttons.y" Both Live,
            "input.buttons.lb" Both Live,
            "input.buttons.rb" Both Live,
            "input.buttons.lt" Both Live,
            "input.buttons.rt" Both Live,
            "input.buttons.ls" Both Live,
            "input.buttons.rs" Both Live,
            "input.buttons.view" Both Live,
            "input.buttons.menu" Both Live,
            "input.buttons.up" Both Live,
            "input.buttons.down" Both Live,
            "input.buttons.left" Both Live,
            "input.buttons.right" Both Live,
        ],
    }
    "Overlays" {
        "Performance overlay": [
            "display.perf_hud" Both Live,
            "display.perf_hud_corner" Both Live,
            "display.perf_hud_scale" Both Live,
            "display.perf_hud_alpha" Both Live,
            "display.perf_hud_background" Both Live,
        ],
        "MangoHud": [
            "display.hud" Both NextLaunch,
            "display.hud_config" Launcher NextLaunch,
        ],
        "Achievements": [
            "title.achievement_popups" Launcher NextLaunch,
        ],
    }
    "System" {
        "Hardware": [
            "title.console" Launcher NextLaunch,
            "title.affinity" Launcher NextLaunch,
            "driver.vulkan" Hidden NextLaunch,
            "driver.gpu" Hidden NextLaunch,
            "driver.env" Hidden NextLaunch,
            "dev.compute_lanes" Hidden NextLaunch,
            "dev.recoded_shaders" Hidden NextLaunch,
        ],
        "Memory": [
            "run.keep_free" Launcher NextLaunch,
            "run.compile_keep_free" Launcher NextLaunch,
            "run.swap_max" Launcher NextLaunch,
        ],
        "Captures": [
            "run.performance_history" Launcher NextLaunch,
        ],
    }
    "Discord" {
        "Discord": [
            "discord.status" Launcher NextLaunch,
            "discord.mission" Launcher NextLaunch,
            "discord.location" Launcher NextLaunch,
            "discord.elapsed" Launcher NextLaunch,
            "discord.icon" Launcher NextLaunch,
            "discord.custom_icon" Launcher NextLaunch,
            "discord.custom_small_icon" Launcher NextLaunch,
        ],
    }
    "Paths" {
        "Paths": [
            "paths.saves" Launcher NextLaunch,
            "paths.cache" Launcher NextLaunch,
            "paths.logs" Launcher NextLaunch,
            "paths.deps" Launcher NextLaunch,
        ],
    }
}

/// The graphics preset leads the Graphics group; the title's other graphics settings follow, one section for each
/// of `graphics_ui::GROUPS` past the preset's, shown with "Show advanced".
const PRESET: Row = Row { key: "graphics.preset", group: "Graphics", section: "Preset", ui: Both, applies: NextLaunch, advanced: false };

/// A setting's row, and its place: the index of its section among every section, then its index in that section.
pub fn find(key: &str) -> Option<(Row, (usize, usize))> {
    if key == PRESET.key {
        return Some((PRESET, (0, 0)));
    }
    let placed = sections().enumerate().find_map(|(section, rows)| {
        let at = rows.iter().position(|row| row.key == key)?;
        Some((rows[at], (section + 1, at)))
    });
    placed.or_else(|| {
        let last = sections().count();
        graphics_ui::GROUPS.iter().enumerate().skip(1).find_map(|(group, graphics)| {
            let at = graphics.keys.iter().position(|own| *own == key)?;
            let row = Row { key: graphics.keys[at], group: "Graphics", section: graphics.title, ui: Both, applies: NextLaunch, advanced: true };
            Some((row, (last + group, at)))
        })
    })
}

pub fn sections() -> impl Iterator<Item = &'static [Row]> {
    TABLE.chunk_by(|a, b| a.section == b.section)
}

/// Whether `key` is one of the title's graphics settings listed only under "Show advanced": the ones the table
/// places in a main section are listed there instead.
pub fn advanced(key: &str) -> bool {
    find(key).is_some_and(|(row, _)| row.advanced)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings;

    fn entries() -> Vec<pengvin_core::config::Entry> {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("config.toml");
        std::fs::write(&file, "").unwrap();
        settings::resolve(Some(&file), None, &[]).unwrap().entries()
    }

    #[test]
    fn every_setting_has_a_place_a_title_and_a_group() {
        let entries = entries();
        let missing: Vec<_> = entries.iter().filter(|entry| !entry.diagnostic && find(&entry.key).is_none()).map(|entry| &entry.key).collect();
        assert!(missing.is_empty(), "no row in the layout: {missing:?}");
        for entry in entries.iter().filter(|entry| !entry.diagnostic) {
            let (row, _) = find(&entry.key).unwrap();
            assert!(GROUPS.contains(&row.group), "{}: group {} is not listed", entry.key, row.group);
            assert!(!entry.title.is_empty(), "{} has no title", entry.key);
        }
    }

    #[test]
    fn every_pause_menu_setting_has_a_console_key() {
        let keys = crate::pengvin_menu::console::keys();
        let mut settings = Vec::new();
        pengvin_core::config::Section::entries(&settings::Settings::default(), "", &Default::default(), &mut settings);
        for entry in &settings {
            if find(&entry.key).is_some_and(|(row, _)| row.ui == Ui::Both) {
                assert!(keys.contains(&entry.key.as_str()), "no console setter for {}", entry.key);
            }
        }
        for key in keys {
            assert!(settings.iter().any(|entry| entry.key == key), "unknown console key {key}");
        }
    }

    #[test]
    fn every_row_is_a_setting_and_shows_once() {
        let entries = entries();
        let mut seen = std::collections::BTreeSet::new();
        for row in TABLE.iter().chain([&PRESET]) {
            assert!(entries.iter().any(|entry| entry.key == row.key), "{} is not a setting", row.key);
            assert!(seen.insert(row.key), "{} shows twice", row.key);
        }
    }

    /// The launcher shows a setting's text through its translations, whose template a scan of the sources writes:
    /// a title, help line, group or choice declared where the scan does not look would show only in English.
    #[test]
    fn every_setting_text_is_in_the_translation_template() {
        use pengvin_core::config::Shape;
        let template = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../crates/pengvin-gui/translations/pengvin.pot")).unwrap();
        let listed = |text: &str| template.contains(&format!("msgid \"{}\"\n", text.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n")));
        let mut texts: Vec<String> = GROUPS.iter().chain(graphics_ui::GROUPS.iter().map(|group| &group.title)).map(|name| name.to_string()).collect();
        for entry in entries() {
            texts.extend([entry.title.clone(), entry.help.to_owned(), entry.group.to_owned()]);
            if let Some((row, _)) = find(&entry.key) {
                texts.extend([row.group.to_owned(), row.section.to_owned()]);
            }
            if let Shape::Choice { options, .. } = &entry.shape {
                texts.extend(options.iter().map(|option| option.label.to_string()));
            }
        }
        texts.retain(|text| text.chars().any(char::is_alphabetic) && !listed(text));
        texts.dedup();
        assert!(texts.is_empty(), "not in the template, so shown in English: {texts:?}\nWrite it: cargo test -p pengvin-gui -- --ignored update_template");
    }

    #[test]
    fn a_group_lists_its_sections_in_one_run_each() {
        let mut runs: Vec<(&str, &str)> = TABLE.iter().map(|row| (row.group, row.section)).collect();
        runs.dedup();
        let count = runs.len();
        runs.sort_unstable();
        runs.dedup();
        assert_eq!(runs.len(), count, "a section is split: {runs:?}");
    }
}
