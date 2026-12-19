use pengvin_gui::slint::{ModelRc, SharedString};

use super::*;

fn text(value: Option<&[u8]>) -> Option<String> {
    value.map(|v| String::from_utf8_lossy(v).into_owned())
}

#[test]
fn a_setting_reads_as_kerosene_reads_it() {
    let cases: [(&str, &[u8], Option<&str>); 8] = [
        ("a BOM at the start", b"\xEF\xBB\xBFlanguage=de-DE\n", Some("de-DE")),
        ("spaces and CRLF", b"  language = fr-FR \r\n", Some("fr-FR")),
        ("comments and sections", b"#language=xx\n;language=yy\n[language=zz]\n", None),
        ("the last line wins", b"language=es-MX\nx=1\nlanguage=tr-TR\n", Some("tr-TR")),
        ("no newline at the end", b"x=1\r\nlanguage=pt-BR", Some("pt-BR")),
        ("a BOM later is part of the key", b"x=1\n\xEF\xBB\xBFlanguage=ru-RU\n", None),
        ("keys keep their case", b"Language=zh-CN\n", None),
        ("other bytes around", b"name=\xE9t\xE9\nlanguage=de-DE\n", Some("de-DE")),
    ];
    for (case, file, want) in cases {
        assert_eq!(text(value(file, "language")), want.map(str::to_owned), "{case}");
    }
}

#[test]
fn only_the_setting_changes_and_every_other_byte_stays() {
    let cases: [(&str, &[u8], &[u8]); 9] = [
        (
            "BOM, CRLF, comments and unknown keys",
            b"\xEF\xBB\xBF# Kerosene\r\naccent=3\r\nlanguage=es-MX\r\n; note\r\nfoo = bar\r\n",
            b"\xEF\xBB\xBF# Kerosene\r\naccent=3\r\nlanguage=de-DE\r\n; note\r\nfoo = bar\r\n",
        ),
        ("on the BOM line", b"\xEF\xBB\xBFlanguage=es-MX\r\nx=1\r\n", b"\xEF\xBB\xBFlanguage=de-DE\r\nx=1\r\n"),
        ("its own spacing", b"  language = es-MX  \nx=1\n", b"  language = de-DE\nx=1\n"),
        ("every line Kerosene could read", b"language=a\nx=1\nlanguage=b", b"language=de-DE\nx=1\nlanguage=de-DE"),
        ("a comment is not the setting", b"# language=es-MX\naccent=1\n", b"# language=es-MX\naccent=1\nlanguage=de-DE\n"),
        ("added after a last line without one", b"accent=1\r\nx=2", b"accent=1\r\nx=2\r\nlanguage=de-DE\r\n"),
        ("a new file", b"", b"language=de-DE\n"),
        ("bytes that are not UTF-8", b"name=\xE9t\xE9\nlanguage=es-MX\n", b"name=\xE9t\xE9\nlanguage=de-DE\n"),
        ("a section header is not a key", b"[language]\n", b"[language]\nlanguage=de-DE\n"),
    ];
    for (case, file, want) in cases {
        let got = with_value(file, "language", "de-DE");
        assert_eq!(got, want, "{case}: {:?}", String::from_utf8_lossy(&got));
    }
}

#[test]
fn the_menu_key_list_is_what_kerosenes_picker_takes_and_shows_the_key_in_use() {
    // (case, settings.ini, key in use, offered, not offered)
    let cases: [(&str, &str, &str, &[&str], &[&str]); 12] = [
        ("unset", "", "F4", &["F6", "Insert", "B", "0", ";", "Num ."], &["F1", "F2", "F3", "F5", "F11", "W", "A", "S", "D", "-"]),
        ("a name in any case", "menu_key=f8", "F8", &["F4"], &[]),
        ("a code", "menu_key=0x75", "F6", &[], &[]),
        ("none is no menu key", "menu_key=none", "F4", &[], &[]),
        ("PengVIn's key", "menu_key=F2", "F4", &[], &["F2"]),
        ("Villain Wear's key", "menu_key=F5", "F4", &[], &["F5"]),
        ("a key it can't use", "menu_key=W", "F4", &[], &["W"]),
        ("another hotkey's", "clean_key=F4", "F12", &[], &["F4"]),
        ("and the next spare", "clean_key=F4\nspooner_key=f12", "F8", &[], &["F4", "F12"]),
        ("a key binding's", "keybind.1=Ctrl+F7|none|0|1|Player|Heal\nkeybind.2=F9|0|1|Player|Heal", "F4", &[], &["F7", "F9"]),
        ("its own, shared", "menu_key=F6\nclean_key=F6", "F6", &["F6"], &[]),
        ("ViceHook keeps Reload Plugins' key", "reload_plugins_key=F6", "F4", &["F6"], &[]),
    ];
    for (case, file, want, offered, refused) in cases {
        let (keys, current) = menu_keys(file.as_bytes());
        let names: Vec<&str> = keys.iter().map(|&i| KEYS[i].0.as_str()).collect();
        assert_eq!(KEYS[current].0, want, "{case}");
        for name in offered {
            assert!(names.contains(name), "{case}: {name} is not offered");
        }
        for name in refused {
            assert!(!names.contains(name), "{case}: {name} is offered");
            assert!(set_menu_key(file.as_bytes(), name).is_err(), "{case}: {name} is written");
        }
        // Picking what is offered writes that key, which then reads back as the menu's.
        for name in names.iter().filter(|n| **n != want) {
            let changed = set_menu_key(file.as_bytes(), name).unwrap();
            assert_eq!(KEYS[menu_keys(&changed).1].0, *name, "{case}: {name}");
        }
    }
}

#[test]
fn a_pad_pick_writes_a_pair_the_menu_can_take() {
    // (case, settings.ini, place, button, menu_pad written, or nothing changed)
    let cases: [(&str, &str, usize, &str, Option<&str>); 12] = [
        ("unset is RB + Up", "", 0, "LB", Some("LB+Up")),
        ("not ViceMenu's", "", 1, "Right", Some("LB+Right")),
        ("not Villain Wear's", "", 1, "Left", Some("LB+Left")),
        ("the other's button swaps", "", 0, "Up", Some("Up+RB")),
        ("the same pair", "", 0, "RB", None),
        ("in its own order", "menu_pad=down+rb", 1, "LB", Some("Down+LB")),
        ("not apart on the d-pad", "menu_pad=Up+LB", 1, "Down", Some("LB+Down")),
        ("not across it", "menu_pad=Up+LB", 1, "Left", Some("LB+Left")),
        ("not another hotkey's", "menu_pad=LB+Up\nclean_pad=LB+Down", 1, "Down", Some("RB+Down")),
        ("not a key binding's", "menu_pad=LB+X\nkeybind.1=none|LB+A|0|1|Player|Heal", 1, "A", Some("X+A")),
        ("a reserved pair reads as unset", "menu_pad=RB + Right", 0, "LB", Some("LB+Up")),
        ("so does the other", "menu_pad=Left+RB", 0, "LB", Some("LB+Up")),
    ];
    for (case, file, place, button, want) in cases {
        let changed = set_menu_pad(file.as_bytes(), place, button).unwrap();
        match want {
            Some(pair) => assert_eq!(text(value(&changed, "menu_pad")), Some(pair.to_owned()), "{case}"),
            None => assert_eq!(changed, file.as_bytes(), "{case}"),
        }
    }
    assert!(set_menu_pad(b"", 0, "Start").is_err());
    assert!(set_menu_pad(b"", 2, "LB").is_err());
}

#[test]
fn only_kerosene_gets_settings_and_they_offer_its_languages_with_a_locale_file() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let folder = root.join(".pengvin/data/Kerosene");
    fs::create_dir_all(folder.join("locales")).unwrap();
    for name in ["de-DE.ini", "es-MX.ini", "it-IT.ini", "fr-FR.txt"] {
        fs::write(folder.join("locales").join(name), "").unwrap();
    }
    let meta = |name: &str, author: &str| Metadata { name: name.into(), author: author.into(), ..Metadata::default() };
    let kerosene = meta(NAME, AUTHOR);
    // (case, file, API, metadata, settings.ini) -> (language shown, settings found)
    let cases: [(&str, &str, &str, &Metadata, Option<&str>, Option<&str>); 6] = [
        ("switched off, no settings.ini yet", "Kerosene.so.disabled", "PengVIn Native", &kerosene, None, Some("English (US)")),
        ("a language it has", "Kerosene.so", "PengVIn Native", &kerosene, Some("language=es-MX\r\n"), Some("Español (Latinoamérica)")),
        ("a language without its file", "Kerosene.so", "PengVIn Native", &kerosene, Some("language=fr-FR\n"), Some("English (US)")),
        ("another author", "Kerosene.so", "PengVIn Native", &meta(NAME, "Someone"), None, None),
        ("another mod", "Kerosene.so", "PengVIn Native", &meta("Menu", AUTHOR), None, None),
        ("another API", "Kerosene.so", "PengVIn v1", &kerosene, None, None),
    ];
    for (case, file, label, meta, ini, want) in cases {
        let _ = fs::remove_file(folder.join(SETTINGS));
        if let Some(ini) = ini {
            fs::write(folder.join(SETTINGS), ini).unwrap();
        }
        let found = find(root, file, label, meta);
        assert_eq!(found.as_ref().map(|s| s.languages[s.language]), want, "{case}");
        if let Some(settings) = found {
            assert_eq!(settings.languages, ["English (US)", "Deutsch", "Español (Latinoamérica)"], "{case}");
            assert_eq!(settings.file, ini.is_some(), "{case}");
        }
    }
    let changed = set_language(&folder, b"accent=1\n", "Deutsch").unwrap();
    assert_eq!(changed, b"accent=1\nlanguage=de-DE\n");
    assert_eq!(set_language(&folder, b"accent=1\n", "English (US)").unwrap(), b"accent=1\n");
    assert!(set_language(&folder, b"", "Français").is_err());
}

/// A Linux x86-64 shared object as far as the page reads one: `pengvin_mod_entry` and the
/// launcher's metadata section.
pub(in super::super) fn library(name: &str, author: &str) -> Vec<u8> {
    library_at(name, author, "1")
}

/// [`library`], carrying `version`.
pub(in super::super) fn library_at(name: &str, author: &str, version: &str) -> Vec<u8> {
    let meta = format!(r#"{{"name":"{name}","author":"{author}","version":"{version}"}}"#);
    let dynstr = b"\0pengvin_mod_entry\0";
    let mut dynsym = vec![0u8; 48];
    dynsym[24..28].copy_from_slice(&1u32.to_le_bytes());
    dynsym[28] = 0x12; // STB_GLOBAL, STT_FUNC
    dynsym[30..32].copy_from_slice(&1u16.to_le_bytes()); // in .text
    dynsym[40..48].copy_from_slice(&1u64.to_le_bytes());
    let shstrtab = b"\0.text\0.dynstr\0.dynsym\0.pengvin.mod\0.shstrtab\0";
    // (name, type, flags, contents, link, info, entry size)
    let sections: [(u32, u32, u64, &[u8], u32, u32, u64); 5] = [
        (1, 1, 6, &[0xC3; 16], 0, 0, 0),
        (7, 3, 2, dynstr, 0, 0, 0),
        (15, 11, 2, &dynsym, 2, 1, 24),
        (23, 1, 0, meta.as_bytes(), 0, 0, 0),
        (36, 3, 0, shstrtab, 0, 0, 0),
    ];
    let mut elf = vec![0u8; 64];
    let mut headers = vec![0u8; 64];
    for (name, kind, flags, contents, link, info, entry) in sections {
        while elf.len() % 8 != 0 {
            elf.push(0);
        }
        let mut header = Vec::with_capacity(64);
        header.extend(name.to_le_bytes());
        header.extend(kind.to_le_bytes());
        header.extend(flags.to_le_bytes());
        header.extend(0u64.to_le_bytes());
        header.extend((elf.len() as u64).to_le_bytes());
        header.extend((contents.len() as u64).to_le_bytes());
        header.extend(link.to_le_bytes());
        header.extend(info.to_le_bytes());
        header.extend(8u64.to_le_bytes());
        header.extend(entry.to_le_bytes());
        headers.extend(header);
        elf.extend_from_slice(contents);
    }
    while elf.len() % 8 != 0 {
        elf.push(0);
    }
    let table = elf.len() as u64;
    elf.extend(headers);
    let mut put = |at: usize, bytes: &[u8]| elf[at..at + bytes.len()].copy_from_slice(bytes);
    put(0, b"\x7fELF\x02\x01\x01");
    put(16, &3u16.to_le_bytes()); // ET_DYN
    put(18, &62u16.to_le_bytes()); // EM_X86_64
    put(20, &1u32.to_le_bytes());
    put(40, &table.to_le_bytes());
    put(52, &64u16.to_le_bytes());
    put(58, &64u16.to_le_bytes());
    put(60, &6u16.to_le_bytes());
    put(62, &5u16.to_le_bytes());
    elf
}

/// A 2x1 RGBA PNG.
const PNG: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52, 0x00, 0x00, 0x00,
    0x02, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0xf4, 0x22, 0x7f, 0x8a, 0x00, 0x00, 0x00, 0x0e, 0x49,
    0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xf8, 0xef, 0xd0, 0xf0, 0x1f, 0x84, 0x01, 0x18, 0x77, 0x05, 0x7d, 0x27, 0x87,
    0xc4, 0xe2, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
];

#[test]
fn the_page_shows_kerosenes_banner_when_it_decodes_and_edits_its_settings_once_the_title_is_closed() {
    use super::super::super::{AppWindow, Preferences, Snapshot, assemble};
    use pengvin_gui::slint::Model;

    let _surface = pengvin_gui::Offscreen::new(800, 600).expect("offscreen window");
    let preferences = tempfile::tempdir().unwrap();
    let app = assemble(AppWindow::new().unwrap(), Preferences::fresh(preferences.path().join("gui.json")), None, None, None);
    // (case, banner.png) -> banner shown
    let cases: [(&str, Option<&[u8]>, bool); 3] =
        [("a PNG", Some(PNG), true), ("not an image", Some(b"not a PNG"), false), ("none", None, false)];
    for (case, banner, shown) in cases {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join("mods");
        let folder = root.join(".pengvin/data/Kerosene");
        fs::create_dir_all(folder.join("locales")).unwrap();
        fs::write(folder.join("locales/de-DE.ini"), "").unwrap();
        fs::write(root.join("Kerosene.so.disabled"), library(NAME, AUTHOR)).unwrap();
        fs::write(root.join("Menu.so"), library("Menu", AUTHOR)).unwrap();
        if let Some(bytes) = banner {
            fs::write(folder.join("banner.png"), bytes).unwrap();
        }
        let ini: &[u8] = b"\xEF\xBB\xBF# Kerosene\r\nlanguage=de-DE\r\nclean_key=F1\r\nmenu_key=Page Up\r\nmenu_pad=LB+Up\r\n";
        fs::write(folder.join(SETTINGS), ini).unwrap();
        let config = home.path().join("config.toml");
        fs::write(&config, format!("[title]\nmods = '{}'\n", root.display())).unwrap();
        app.state.borrow_mut().config = Some(config.clone());
        app.state.borrow_mut().snapshot = Some(Snapshot::read_from(Some(&config), None));
        app.state.borrow_mut().activity = Activity::Idle;
        app.fill_mods_now();

        let ui = app.mods_ui();
        // Each row: its file, whether its banner shows, and the language, menu key and pad pair it shows.
        let rows: Vec<_> = ui.get_items().iter().filter(|row| !row.offered).map(|row| {
            let k = &row.settings;
            let at = |i: i32| usize::try_from(i).unwrap_or(usize::MAX);
            let name = |names: &ModelRc<SharedString>, i: i32| names.row_data(at(i)).map(|n| n.to_string()).unwrap_or_default();
            let settings = row.kerosene.then(|| {
                (name(&k.languages, k.language), name(&k.keys, k.key), [k.first, k.second].map(|i| BUTTONS.get(at(i)).copied()))
            });
            (row.file.to_string(), k.banner.size().width > 0, settings)
        }).collect();
        let kerosene = ("Deutsch".to_owned(), "Page Up".to_owned(), [Some("LB"), Some("Up")]);
        assert_eq!(
            rows,
            [("Kerosene.so.disabled".to_owned(), shown, Some(kerosene)), ("Menu.so".to_owned(), false, None)],
            "{case}"
        );

        ui.invoke_set_language(s("Kerosene.so.disabled"), s("English (US)"));
        ui.invoke_set_menu_pad(s("Kerosene.so.disabled"), 1, s("Y"));
        ui.invoke_set_menu_key(s("Menu.so"), s("F6"));
        app.state.borrow_mut().activity = Activity::Playing;
        ui.invoke_set_menu_key(s("Kerosene.so.disabled"), s("F6"));

        let want: &[u8] = b"\xEF\xBB\xBF# Kerosene\r\nlanguage=en-US\r\nclean_key=F1\r\nmenu_key=Page Up\r\nmenu_pad=LB+Y\r\n";
        assert_eq!(fs::read(folder.join(SETTINGS)).unwrap(), want, "{case}");
        assert!(!root.join(".pengvin/data/Menu").exists(), "{case}: another mod's folder was written");
    }
}
