use pengvin_loader::mods::LastLoad;

use super::library::{Entry, Metadata};
use super::matches;

fn entry(file: &str, name: &str, author: &str, version: &str) -> Entry {
    Entry {
        file: file.into(),
        label: "PengVIn v2",
        meta: Metadata { name: name.into(), author: author.into(), version: version.into(), description: String::new() },
        problem: String::new(),
        enabled: true,
        switchable: true,
        last: None,
        kerosene: None,
        readme: None,
    }
}

#[test]
fn a_row_is_titled_by_its_metadata_or_by_the_file_without_switch_marks() {
    let cases = [
        (entry("SixM.so", "SixM Linux", "SixM / PengVIn", "0.2.0"), "SixM Linux", "SixM / PengVIn  /  0.2.0"),
        (entry("SixM.so.disabled", "", "", ""), "SixM", ""),
        (entry("plugins/_Menu.asi", "", "", "1.1"), "Menu", "1.1"),
        (entry("plugins/Trainer.v2.asi", "", "Ann", ""), "Trainer.v2", "Ann"),
    ];
    for (entry, title, byline) in cases {
        let file = entry.file.clone();
        let row = entry.row();
        assert_eq!((row.title.as_str(), row.byline.as_str()), (title, byline), "{file}");
        assert_eq!(row.file.as_str(), file);
    }
}

#[test]
fn a_row_states_the_last_load_and_its_error_only_for_a_time_it_can_place() {
    let cases = [
        (1_765_749_600, None, (false, true)),
        (1_765_749_600, Some("refused"), (false, false)),
        (u64::MAX, Some("refused"), (true, true)),
    ];
    for (at, error, want) in cases {
        let mut entry = entry("SixM.so", "", "", "");
        entry.last = Some(LastLoad { file: entry.file.clone(), at, error: error.map(Into::into) });
        let row = entry.row();
        assert_eq!((row.last_load.is_empty(), row.load_error.is_empty()), want, "{at} {error:?}");
    }
}

#[test]
fn the_search_matches_title_byline_kind_and_file_in_lower_case() {
    let row = entry("plugins/_Menu.asi", "Vice Menu", "Ann", "1.1").row();
    let cases = [("", true), ("vice", true), ("ann", true), ("pengvin v2", true), ("_menu.asi", true), ("sixm", false)];
    for (query, want) in cases {
        assert_eq!(matches(&row, query), want, "{query:?}");
    }
}

#[test]
fn switching_a_built_in_mod_changes_only_its_switch_in_the_open_profile() {
    use super::super::{AppWindow, Preferences, Snapshot, assemble};
    use pengvin_gui::slint::Model;

    let _surface = pengvin_gui::Offscreen::new(800, 600).expect("offscreen window");
    let home = tempfile::tempdir().unwrap();
    let file = home.path().join("config.toml");
    let app = assemble(AppWindow::new().unwrap(), Preferences::fresh(home.path().join("gui.json")), None, None, None);
    app.state.borrow_mut().config = Some(file.clone());
    // No mods folder, and Villain Wear as a folder of its own, the way it was set before it had a switch.
    let top = "[title]\nvillain_wear = '/wear'\n";
    let profile = "[title]\nvillain_wear = false\n\n[profile.modded.title]\nvillain_wear = '/wear'\n";
    for (config, name) in [(top, None), (profile, Some("modded".to_owned()))] {
        std::fs::write(&file, config).unwrap();
        app.state.borrow_mut().profile = name.clone();
        for on in [false, true] {
            app.state.borrow_mut().snapshot = Some(Snapshot::read_from(Some(&file), name.clone()));
            app.toggle_mod("title.villain_wear", on);
            app.state.borrow_mut().snapshot = Some(Snapshot::read_from(Some(&file), name.clone()));
            app.fill_mods_now();
            let rows: Vec<_> = app.mods_ui().get_items().iter().map(|row| (row.file.to_string(), row.enabled, row.folder.to_string())).collect();
            assert!(rows.contains(&("title.villain_wear".into(), on, "/wear".into())), "{name:?} {on}: {rows:?}");
            assert!(rows.iter().any(|(key, enabled, _)| key == "title.mod_menu" && !enabled), "{name:?} {on}: {rows:?}");
            if name.is_some() {
                let table: toml::Table = toml::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
                let top_wear = table.get("title").and_then(|t| t.get("villain_wear")).and_then(toml::Value::as_bool);
                assert_eq!(top_wear, Some(false), "{name:?} {on}: top-level villain_wear changed");
            }
        }
    }
}

/// A Windows x86-64 DLL as far as the page reads one: its headers and one empty section.
fn dll() -> Vec<u8> {
    let mut d = vec![0u8; 0x400];
    let mut put = |at: usize, bytes: &[u8]| d[at..at + bytes.len()].copy_from_slice(bytes);
    put(0, b"MZ");
    put(0x3C, &0x40u32.to_le_bytes());
    put(0x40, b"PE\0\0");
    put(0x44, &0x8664u16.to_le_bytes());
    put(0x46, &1u16.to_le_bytes());
    put(0x54, &240u16.to_le_bytes());
    put(0x56, &0x2022u16.to_le_bytes());
    let opt = 0x58;
    put(opt, &0x20Bu16.to_le_bytes());
    put(opt + 24, &0x1_8000_0000u64.to_le_bytes());
    put(opt + 32, &0x1000u32.to_le_bytes());
    put(opt + 36, &0x200u32.to_le_bytes());
    put(opt + 56, &0x2000u32.to_le_bytes());
    put(opt + 60, &0x200u32.to_le_bytes());
    put(opt + 108, &16u32.to_le_bytes());
    let section = opt + 240;
    put(section, b".text");
    put(section + 8, &0x200u32.to_le_bytes());
    put(section + 12, &0x1000u32.to_le_bytes());
    put(section + 16, &0x200u32.to_le_bytes());
    put(section + 20, &0x200u32.to_le_bytes());
    d
}

#[test]
fn only_a_mod_switched_on_in_the_default_folder_sets_the_profiles_mods_folder() {
    use super::super::{AppWindow, Preferences, Snapshot, assemble};
    use std::path::Path;

    let _surface = pengvin_gui::Offscreen::new(800, 600).expect("offscreen window");
    let home = tempfile::tempdir().unwrap();
    let file = home.path().join("config.toml");
    let fallback = home.path().join("mods");
    let chosen = home.path().join("chosen");
    let app = assemble(AppWindow::new().unwrap(), Preferences::fresh(home.path().join("gui.json")), None, None, None);
    app.state.borrow_mut().config = Some(file.clone());
    app.mods.borrow_mut().fallback = fallback.clone();
    let profile_names = format!("[title]\nmods = '{}'\n", chosen.display());
    // (case, config, folders made, plug-in, switch on) -> (folder listed, title.mods written)
    let cases: [(&str, &str, &[&Path], &str, bool, Option<&Path>, Option<&Path>); 4] = [
        ("on in the default folder", "", &[&fallback], "_Menu.asi", true, Some(&fallback), Some(&fallback)),
        ("off in the default folder", "", &[&fallback], "Menu.asi", false, Some(&fallback), None),
        ("on in the profile's folder", &profile_names, &[&fallback, &chosen], "_Menu.asi", true, Some(&chosen), None),
        ("no default folder", "", &[], "_Menu.asi", true, None, None),
    ];
    for (case, config, folders, plugin, on, want_listed, want_written) in cases {
        for folder in [&fallback, &chosen] {
            let _ = std::fs::remove_dir_all(folder);
        }
        for folder in folders {
            std::fs::create_dir_all(folder.join("plugins")).unwrap();
            std::fs::write(folder.join("plugins").join(plugin), dll()).unwrap();
        }
        std::fs::write(&file, config).unwrap();
        app.state.borrow_mut().snapshot = Some(Snapshot::read_from(Some(&file), None));
        app.fill_mods_now();
        let listed = app.mods_ui().get_folder().to_string();
        assert_eq!(listed, want_listed.map(|p| p.display().to_string()).unwrap_or_default(), "{case}");

        app.toggle_mod(&format!("plugins/{plugin}"), on);

        if let Some(folder) = want_listed {
            let switched = if on { plugin.trim_start_matches('_').to_owned() } else { format!("_{plugin}") };
            assert!(folder.join("plugins").join(switched).is_file(), "{case}: not switched");
        }
        let text = std::fs::read_to_string(&file).unwrap();
        match want_written {
            Some(folder) => {
                let table: toml::Table = toml::from_str(&text).unwrap();
                let asi = table.get("title").and_then(|title| title.get("mods")).and_then(toml::Value::as_str);
                assert_eq!(asi, Some(folder.to_str().unwrap()), "{case}");
            }
            None => assert_eq!(text, config, "{case}: the profile changed"),
        }
    }
}

#[test]
fn the_page_shows_the_chosen_mods_readme_and_keeps_its_place_until_the_file_changes() {
    use super::super::{AppWindow, Preferences, Snapshot, assemble};
    use pengvin_gui::slint::Model;

    let _surface = pengvin_gui::Offscreen::new(800, 600).expect("offscreen window");
    let home = tempfile::tempdir().unwrap();
    let mods = home.path().join("mods");
    let plugins = mods.join("plugins");
    std::fs::create_dir_all(&plugins).unwrap();
    for name in ["_Menu.asi", "Other.asi"] {
        std::fs::write(plugins.join(name), dll()).unwrap();
    }
    let readme = plugins.join("Menu.md");
    std::fs::write(&readme, "# Menu\n\none\n\ntwo").unwrap();
    let app = assemble(AppWindow::new().unwrap(), Preferences::fresh(home.path().join("gui.json")), None, None, None);
    let file = home.path().join("config.toml");
    std::fs::write(&file, format!("[title]\nmods = '{}'\n", mods.display())).unwrap();
    app.state.borrow_mut().snapshot = Some(Snapshot::read_from(Some(&file), None));
    let ui = app.mods_ui();
    let choose = |name: &str| {
        ui.set_chosen(app.mods.borrow().all.iter().find(|entry| entry.file.ends_with(name)).unwrap().clone());
        app.show_readme(true);
    };
    let shown = || (ui.get_readme().row_count(), ui.get_scrolled());

    app.fill_mods_now();
    choose("_Menu.asi");
    assert_eq!(shown(), (2, 0.0), "without the title it repeats");
    ui.set_scrolled(-40.0);
    std::fs::rename(plugins.join("_Menu.asi"), plugins.join("Menu.asi")).unwrap();
    let mut renamed = ui.get_chosen();
    renamed.file = "plugins/Menu.asi".into();
    ui.set_chosen(renamed);
    app.fill_mods_now();
    assert_eq!(shown(), (2, -40.0), "switched on");
    std::fs::write(&readme, "one\n\ntwo\n\nthree").unwrap();
    app.fill_mods_now();
    assert_eq!(shown(), (3, 0.0), "written again");
    ui.set_scrolled(-40.0);
    choose("Other.asi");
    assert_eq!(shown(), (0, 0.0), "a mod without one");
}
