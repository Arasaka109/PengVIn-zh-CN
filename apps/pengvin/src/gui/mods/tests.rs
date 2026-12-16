use pengvin_loader::mods::LastLoad;

use super::library::{Entry, Metadata};
use super::matches;

fn entry(file: &str, name: &str, author: &str, version: &str) -> Entry {
    Entry {
        file: file.into(),
        label: "PengVIn Native",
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
    let row = entry("Kerosene.so", "Vice Menu", "Ann", "1.1").row();
    let cases = [("", true), ("vice", true), ("ann", true), ("pengvin native", true), ("kerosene.so", true), ("sixm", false)];
    for (query, want) in cases {
        assert_eq!(matches(&row, query), want, "{query:?}");
    }
}

#[test]
fn a_built_in_mod_is_switched_in_the_mods_folder_the_title_loads_and_only_once_built() {
    use super::super::{AppWindow, Preferences, Snapshot, assemble};
    use pengvin_gui::slint::Model;
    use pengvin_loader::mods::{BuiltinMod, discover_packages_with_builtins};

    let _surface = pengvin_gui::Offscreen::new(800, 600).expect("offscreen window");
    let home = tempfile::tempdir().unwrap();
    let file = home.path().join("config.toml");
    let fallback = home.path().join("mods");
    let chosen = home.path().join("chosen");
    let built_in = |id: &str, library: Option<&str>| {
        let dir = home.path().join("program").join(id);
        std::fs::create_dir_all(&dir).unwrap();
        let library = library.map(|name| dir.join(name));
        if let Some(library) = &library {
            std::fs::write(library, b"").unwrap();
        }
        BuiltinMod {
            id: id.into(),
            name: id.into(),
            version: String::new(),
            author: String::new(),
            description: String::new(),
            dir,
            library,
            missing_reason: Some("Build it first.".into()),
            requires: Vec::new(),
        }
    };
    let located = vec![built_in("cheat-menu", Some("libcheat_menu.so")), built_in("villain-wear", None)];
    let readme = located[0].dir.join("README.md");
    std::fs::write(&readme, "# Cheat Menu\n\nNoclip.").unwrap();
    let app = assemble(AppWindow::new().unwrap(), Preferences::fresh(home.path().join("gui.json")), None, None, None);
    app.state.borrow_mut().config = Some(file.clone());
    {
        let mut shelf = app.mods.borrow_mut();
        shelf.fallback = fallback.clone();
        shelf.located = Some(located.clone());
        shelf.source = Some(Err("No source here.".into()));
    }
    let row = |key: &str| app.mods_ui().get_items().iter().find(|row| row.file == key);
    let loads = |root: &std::path::Path| {
        let plan = discover_packages_with_builtins(root, &located);
        plan.load_order.iter().map(|&i| plan.all[i].id.clone()).collect::<Vec<_>>()
    };
    let names = |folder: &std::path::Path| format!("[title]\nmods = '{}'\n", folder.display());
    // (case, config, the folder the title switches them in)
    for (case, config, root) in [("default folder", names(&fallback), &fallback), ("named folder", names(&chosen), &chosen)] {
        std::fs::write(&file, &config).unwrap();
        app.state.borrow_mut().snapshot = Some(Snapshot::read_from(Some(&file), None));
        app.fill_mods_now();
        let menu = row("/cheat-menu").unwrap_or_else(|| panic!("{case}: no menu row"));
        assert!(!menu.enabled && menu.switchable && menu.problem.is_empty(), "{case}: {menu:?}");
        assert_eq!(menu.folder.as_str(), root.join(".pengvin/data/cheat-menu").to_str().unwrap(), "{case}");
        assert_eq!(menu.readme.as_str(), readme.to_str().unwrap(), "{case}");
        let wear = row("/villain-wear").unwrap_or_else(|| panic!("{case}: no wear row"));
        assert!(!wear.switchable && wear.problem == "No source here.", "{case}: {wear:?}");

        app.toggle_mod("/cheat-menu", true);
        app.toggle_mod("/villain-wear", true);
        assert!(!app.mods_ui().get_build_busy(), "{case}: a build started without a source");
        app.fill_mods_now();

        assert_eq!(loads(root), ["cheat-menu"], "{case}");
        assert!(row("/cheat-menu").is_some_and(|row| row.enabled), "{case}");
        assert!(row("/villain-wear").is_some_and(|row| !row.enabled), "{case}");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), config, "{case}: the profile changed");

        app.toggle_mod("/cheat-menu", false);
        assert!(loads(root).is_empty(), "{case}: still on");
    }

    // A mod in the folder with a built-in's id replaces it.
    std::fs::create_dir_all(chosen.join("cheat-menu")).unwrap();
    std::fs::write(chosen.join("cheat-menu/mod.toml"), "library = 'libcheat_menu.so'\n").unwrap();
    app.fill_mods_now();
    assert!(row("/cheat-menu").is_none());
    assert!(row("/villain-wear").is_some());

    // With mods off, none can be switched.
    let off: Vec<_> = super::builtin::read(None, &located, None).into_iter().map(super::builtin::Found::row).collect();
    assert_eq!(off.len(), 2);
    assert!(off.iter().all(|row| !row.enabled && !row.switchable && !row.problem.is_empty()), "{off:?}");
}

#[test]
fn a_built_in_mod_not_built_is_switched_on_to_build_it_when_this_program_can() {
    use pengvin_loader::mods::BuiltinMod;

    let home = tempfile::tempdir().unwrap();
    let root = home.path().join("mods");
    std::fs::create_dir_all(&root).unwrap();
    let located = vec![BuiltinMod {
        id: "villain-wear".into(),
        name: "Villain Wear".into(),
        version: String::new(),
        author: String::new(),
        description: String::new(),
        dir: home.path().join("program/villain-wear"),
        library: None,
        missing_reason: Some("Build it first.".into()),
        requires: Vec::new(),
    }];
    let wear = |refused: Option<&str>| {
        let rows: Vec<_> = super::builtin::read(Some(&root), &located, refused).into_iter().map(super::builtin::Found::row).collect();
        assert_eq!(rows.len(), 1, "{rows:?}");
        rows.into_iter().next().unwrap()
    };
    let another_build = "PengVIn's source checkout holds another build. Update PengVIn, then try again.";
    assert!(super::builtin::unbuilt(&root, &located, "villain-wear"));

    // Without a source, the row says why, not how a developer builds it.
    let row = wear(Some(another_build));
    assert!(!row.switchable && row.problem == another_build, "no source: {row:?}");
    let row = wear(None);
    assert!(row.switchable && !row.enabled && row.problem.contains("Switching it on builds it first"), "off: {row:?}");

    // Switched on in an earlier version, but not built for this one: off and on again builds it.
    pengvin_loader::mods::save_enabled_override(&root, "villain-wear", true).unwrap();
    let row = wear(None);
    assert!(row.switchable && row.enabled && row.problem.contains("Switch it off and on again"), "on: {row:?}");
    let row = wear(Some(another_build));
    assert!(row.switchable && row.enabled && row.problem == another_build, "on, no source: {row:?}");
}

#[test]
fn a_start_is_with_mods_only_when_it_loads_more_than_the_defaults() {
    use super::super::{AppWindow, Preferences, Snapshot, assemble};
    use super::kerosene::tests::library;
    use pengvin_loader::mods::BuiltinMod;

    let _surface = pengvin_gui::Offscreen::new(800, 600).expect("offscreen window");
    let home = tempfile::tempdir().unwrap();
    let file = home.path().join("config.toml");
    let app = assemble(AppWindow::new().unwrap(), Preferences::fresh(home.path().join("gui.json")), None, None, None);
    let builtin_dir = home.path().join("builtins/cheat-menu");
    std::fs::create_dir_all(&builtin_dir).unwrap();
    let builtin_lib = builtin_dir.join("libcheat_menu.so");
    std::fs::write(&builtin_lib, library("Cheat Menu", "PengVIn")).unwrap();
    app.mods.borrow_mut().located = Some(vec![BuiltinMod {
        id: "cheat-menu".into(),
        name: "Cheat Menu".into(),
        version: "0.1.0".into(),
        author: "PengVIn".into(),
        description: String::new(),
        dir: builtin_dir,
        library: Some(builtin_lib),
        missing_reason: None,
        requires: Vec::new(),
    }]);
    let folder = |name: &str, plugin: &str, enabled: bool| {
        let dir = home.path().join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(plugin), library("Menu", "PengVIn")).unwrap();
        if enabled {
            pengvin_loader::mods::save_enabled_override(&dir, "Menu", true).unwrap();
        }
        dir
    };
    let (on, off, builtin_on) = (
        folder("on", "Menu.so", true),
        folder("off", "Menu.so.disabled", false),
        folder("builtin_on", "Menu.so.disabled", false),
    );
    pengvin_loader::mods::save_enabled_override(&builtin_on, "cheat-menu", true).unwrap();
    app.mods.borrow_mut().fallback = off.clone();
    let mods = |folder: &std::path::Path| format!("[title]\nmods = '{}'\n", folder.display());
    let cases = [
        ("every mod off in the folder", mods(&off), false),
        ("a mod on in the folder", mods(&on), true),
        ("a built-in mod on over a folder with every file off", mods(&builtin_on), true),
        ("a folder that can't be read", mods(&home.path().join("gone")), true),
    ];
    for (case, config, want) in cases {
        std::fs::write(&file, config).unwrap();
        app.state.borrow_mut().snapshot = Some(Snapshot::read_from(Some(&file), None));
        app.fill_mods_now();
        assert_eq!(app.mods_ui().get_modded(), want, "{case}");
    }
}

#[test]
fn a_mod_is_switched_in_the_listed_folder_and_the_profile_stays_as_it_was() {
    use super::super::{AppWindow, Preferences, Snapshot, assemble};
    use super::kerosene::tests::library;
    use std::path::Path;

    let _surface = pengvin_gui::Offscreen::new(800, 600).expect("offscreen window");
    let home = tempfile::tempdir().unwrap();
    let file = home.path().join("config.toml");
    let fallback = home.path().join("mods");
    let chosen = home.path().join("chosen");
    let app = assemble(AppWindow::new().unwrap(), Preferences::fresh(home.path().join("gui.json")), None, None, None);
    app.state.borrow_mut().config = Some(file.clone());
    app.mods.borrow_mut().fallback = fallback.clone();
    // The default folder stands in for the one `title.mods` names while the config names no other.
    let default = format!("[title]\nmods = '{}'\n", fallback.display());
    let named = format!("[title]\nmods = '{}'\n", chosen.display());
    // (case, config, folders made, mod file, pre-enabled, switch on) -> (folder listed, named by the config)
    let cases: [(&str, &str, &[&Path], &str, bool, bool, Option<&Path>, bool); 4] = [
        ("on in the default folder", &default, &[&fallback], "Menu.so.disabled", false, true, Some(&fallback), false),
        ("off in the default folder", &default, &[&fallback], "Menu.so", true, false, Some(&fallback), false),
        ("on in a named folder", &named, &[&fallback, &chosen], "Menu.so.disabled", false, true, Some(&chosen), true),
        ("no default folder", &default, &[], "Menu.so.disabled", false, true, None, false),
    ];
    for (case, config, folders, plugin, pre_enabled, on, want_listed, want_named) in cases {
        for folder in [&fallback, &chosen] {
            let _ = std::fs::remove_dir_all(folder);
        }
        for folder in folders {
            std::fs::create_dir_all(folder).unwrap();
            std::fs::write(folder.join(plugin), library("Menu", "PengVIn")).unwrap();
            if pre_enabled {
                pengvin_loader::mods::save_enabled_override(folder, "Menu", true).unwrap();
            }
        }
        std::fs::write(&file, config).unwrap();
        app.state.borrow_mut().snapshot = Some(Snapshot::read_from(Some(&file), None));
        app.fill_mods_now();
        let ui = app.mods_ui();
        let listed = ui.get_folder().to_string();
        assert_eq!(listed, want_listed.map(|p| p.display().to_string()).unwrap_or_default(), "{case}");
        assert_eq!(ui.get_in_profile(), want_named, "{case}");

        app.toggle_mod(plugin, on);

        if let Some(folder) = want_listed {
            let switched = if on { "Menu.so" } else { "Menu.so.disabled" };
            assert!(folder.join(switched).is_file(), "{case}: not switched");
        }
        assert_eq!(std::fs::read_to_string(&file).unwrap(), config, "{case}: the profile changed");
    }
}

#[test]
fn the_page_shows_the_chosen_mods_readme_and_keeps_its_place_until_the_file_changes() {
    use super::super::{AppWindow, Preferences, Snapshot, assemble};
    use super::kerosene::tests::library;
    use pengvin_gui::slint::Model;

    let _surface = pengvin_gui::Offscreen::new(800, 600).expect("offscreen window");
    let home = tempfile::tempdir().unwrap();
    let mods = home.path().join("mods");
    std::fs::create_dir_all(&mods).unwrap();
    for (file, name) in [("Menu.so.disabled", "Menu"), ("Other.so", "Other")] {
        std::fs::write(mods.join(file), library(name, "PengVIn")).unwrap();
    }
    let readme = mods.join("Menu.md");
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
    choose("Menu.so.disabled");
    assert_eq!(shown(), (2, 0.0), "without the title it repeats");
    ui.set_scrolled(-40.0);
    std::fs::rename(mods.join("Menu.so.disabled"), mods.join("Menu.so")).unwrap();
    let mut renamed = ui.get_chosen();
    renamed.file = "Menu.so".into();
    ui.set_chosen(renamed);
    app.fill_mods_now();
    assert_eq!(shown(), (2, -40.0), "switched on");
    std::fs::write(&readme, "one\n\ntwo\n\nthree").unwrap();
    app.fill_mods_now();
    assert_eq!(shown(), (3, 0.0), "written again");
    ui.set_scrolled(-40.0);
    choose("Other.so");
    assert_eq!(shown(), (0, 0.0), "a mod without one");
}

#[test]
fn villain_wear_row_reports_optional_assets_status() {
    use super::super::{AppWindow, Preferences, Snapshot, assemble};
    use pengvin_gui::slint::Model;
    use pengvin_loader::mods::BuiltinMod;

    let _surface = pengvin_gui::Offscreen::new(800, 600).expect("offscreen window");
    let home = tempfile::tempdir().unwrap();
    let root = home.path().join("mods");
    let file = home.path().join("config.toml");
    std::fs::write(&file, format!("[title]\nmods = '{}'\n", root.display())).unwrap();
    let located: Vec<_> = ["cheat-menu", "villain-wear"]
        .into_iter()
        .map(|id| {
            let dir = home.path().join("program").join(id);
            std::fs::create_dir_all(&dir).unwrap();
            let library = dir.join(format!("lib{}.so", id.replace('-', "_")));
            std::fs::write(&library, b"").unwrap();
            BuiltinMod {
                id: id.into(),
                name: id.into(),
                version: String::new(),
                author: String::new(),
                description: String::new(),
                dir,
                library: Some(library),
                missing_reason: None,
                requires: Vec::new(),
            }
        })
        .collect();
    let app = assemble(AppWindow::new().unwrap(), Preferences::fresh(home.path().join("gui.json")), None, None, None);
    app.state.borrow_mut().config = Some(file.clone());
    app.state.borrow_mut().snapshot = Some(Snapshot::read_from(Some(&file), None));
    app.mods.borrow_mut().located = Some(located);
    let row = |key: &str| app.mods_ui().get_items().iter().find(|row| row.file == key).unwrap();

    app.fill_mods_now();
    let wear = row("/villain-wear");
    assert_eq!(wear.styles, pengvin_gui::StylePack::Missing);
    assert_eq!(row("/cheat-menu").styles, pengvin_gui::StylePack::Unavailable);

    app.mods_ui().set_chosen(wear);
    app.show_readme(true);
    assert!(app.mods_ui().get_readme().row_count() > 0, "embedded Villain Wear README should render");

    let data = root.join(".pengvin/data/villain-wear");
    std::fs::create_dir_all(data.join("villain-wear-meshpatch")).unwrap();
    std::fs::write(data.join("villain-wear-meshpatch/index.tsv"), "ok\n").unwrap();
    std::fs::write(data.join("villain-wear-styles.tsv"), "ok\n").unwrap();
    app.fill_mods_now();
    assert_eq!(row("/villain-wear").styles, pengvin_gui::StylePack::Other);
}
