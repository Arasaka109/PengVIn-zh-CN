//! File operations for the launcher's Mods page. Never load a plug-in into the GUI.
use std::fs::File;
use std::io::{self, Read};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail, ensure};
use object::read::{ReadCache, elf::ElfFile64};
use object::{Architecture, Object, ObjectKind, ObjectSection, ObjectSymbol, SymbolKind};
use pengvin_gui::locale::en;
use pengvin_runtime::mods::{self, LastLoad, ModFile};
use rustix::fs::{CWD, RenameFlags, renameat_with};
use tempfile::NamedTempFile;

const MAX_SIZE: u64 = 256 << 20;

#[derive(Default, serde::Deserialize)]
#[serde(default)]
pub(super) struct Metadata {
    pub name: String,
    pub author: String,
    pub version: String,
    pub description: String,
}

impl Metadata {
    fn parse(bytes: &[u8]) -> Option<Self> {
        let m: Self = serde_json::from_slice(bytes.strip_suffix(&[0]).unwrap_or(bytes)).ok()?;
        let fits = [(&m.name, 64), (&m.author, 64), (&m.version, 32), (&m.description, 320)]
            .into_iter()
            .all(|(v, max)| v.chars().count() <= max && !v.chars().any(char::is_control));
        fits.then_some(m)
    }
}

#[derive(Default)]
pub(super) struct Entry {
    pub file: String,
    pub label: &'static str,
    pub meta: Metadata,
    pub problem: String,
    pub enabled: bool,
    pub switchable: bool,
    /// What the title did with it at its last start with mods.
    pub last: Option<LastLoad>,
    /// Kerosene's own settings, when this is Kerosene.
    pub kerosene: Option<super::kerosene::Settings>,
    /// Where its README is, when it has one.
    pub readme: Option<PathBuf>,
    /// The folder a package keeps its files in, `.pengvin/data/<id>`.
    pub data: Option<PathBuf>,
    /// Its programs may use the network.
    pub network: bool,
    /// Its package's icon, or the one PengVIn keeps for a mod it builds.
    pub icon: Option<super::icon::Icon>,
    /// The name the title keeps its settings under, when it has one.
    pub id: String,
    /// Its own settings, as it registered them at the title's last start with it.
    pub settings: Vec<mods::SavedSetting>,
}

fn regular(path: &Path) -> Result<File> {
    let file = File::options().read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(path)?;
    let info = file.metadata()?;
    ensure!(info.is_file() && info.len() <= MAX_SIZE, en("Choose a regular file up to 256 MiB."));
    Ok(file)
}

fn native(path: &Path) -> bool {
    path.extension().is_some_and(|s| s == "so" || s == "disabled")
}

pub(super) fn disabled(path: &Path) -> bool {
    path.extension().is_some_and(|s| s == "disabled")
}

const APIS: [(&[&str], &str); 3] = [
    (&["pengvin_mod_entry"], "PengVIn Native"),
    (&["pengvin_mod_v2", "pengvin_mod_v1"], "PengVIn Native (compat)"),
    (&["villain_wear_addon_v1"], "Villain Wear Add-on"),
];
const LEGACY: [&str; 5] = ["pengvin_mod_load_v1", "shvi_plugin_load", "vicehook_init", "vh_plugin_init", "vise_plugin_init"];

fn inspect(file: File, path: &Path) -> Result<(&'static str, Metadata)> {
    // Only fetch header, section and symbol ranges. Do not map a library or call a constructor.
    ensure!(native(path), en("Expected a Linux x86-64 shared object."));
    let bytes = ReadCache::new(file);
    let elf = ElfFile64::<object::LittleEndian, _>::parse(&bytes)
        .context(en("Expected a Linux x86-64 shared object."))?;
    ensure!(elf.architecture() == Architecture::X86_64 && elf.kind() == ObjectKind::Dynamic,
        en("Expected a Linux x86-64 shared object."));
    let mut api: Option<usize> = None;
    let mut legacy = false;
    for symbol in elf.dynamic_symbols().filter(|s| s.is_definition() && s.is_global()) {
        let Ok(name) = symbol.name() else { continue };
        if let Some(at) = APIS.iter().position(|(names, _)| names.contains(&name)) {
            ensure!(symbol.kind() == SymbolKind::Text, en("The mod entry point must be a function."));
            api = Some(api.map_or(at, |best| best.min(at)));
        }
        legacy |= LEGACY.contains(&name);
    }
    let label = match api {
        Some(at) => APIS[at].1,
        None if legacy => bail!(en("Built for an old PengVIn and will not load.")),
        None => bail!(en("Not a mod the title can load.")),
    };
    let meta = elf.section_by_name(".pengvin.mod")
        .filter(|section| section.size() <= 4096)
        .and_then(|section| section.data().ok())
        .and_then(Metadata::parse).unwrap_or_default();
    Ok((label, meta))
}

// The loader ignores a .disabled suffix for loose native files. Packaged libraries
// stay at their manifest paths and toggle via `.pengvin/state.toml`.
pub(super) fn other_name(path: &Path, enabled: bool) -> Result<PathBuf> {
    let _file = path.file_name().and_then(|s| s.to_str()).context(en("Invalid file name."))?;
    ensure!(native(path), en("Expected a Linux shared object."));
    Ok(match (enabled, disabled(path)) {
        (true, false) => path.with_added_extension("disabled"),
        (false, true) => path.with_extension(""),
        _ => path.to_path_buf(),
    })
}

/// The record of `file` from the last start. A disabled loose `.so.disabled` file loaded under its
/// `.so` name; a file written after that start is not the one recorded.
fn last_load(records: &[LastLoad], file: &str, renamed: bool, modified: Option<SystemTime>) -> Option<LastLoad> {
    let loaded_as = if renamed { other_name(Path::new(file), false).ok()? } else { PathBuf::from(file) };
    let record = records.iter().find(|record| Path::new(&record.file) == loaded_as)?;
    let newer = modified
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .is_some_and(|since| since.as_secs() > record.at);
    (!newer).then(|| record.clone())
}

fn entry(root: &Path, item: ModFile, records: &[LastLoad]) -> Entry {
    let readme = super::readme::find(root, &item);
    let path = item.path;
    let relative = path.strip_prefix(root).unwrap_or(&path);
    // A name the page can't show or hand back to `toggle` still gets a row, so the others stay usable.
    let Some(file) = relative.to_str().filter(|name| !name.chars().any(char::is_control)) else {
        let shown = relative.to_string_lossy().chars()
            .map(|c| if c.is_control() { char::REPLACEMENT_CHARACTER } else { c }).collect();
        return Entry {
            file: shown,
            label: en("Check file"),
            problem: en("Rename this file in the file manager.").into(),
            enabled: item.enabled,
            ..Entry::default()
        };
    };
    let (label, mut meta, mut problem) = if item.windows {
        (en("Windows mod"), Metadata::default(), en("Made for Windows and will not load.").to_owned())
    } else {
        match inspect_path(&path) {
            Ok((label, meta)) => (label, meta, item.problem),
            Err(error) => (
                en("Check file"),
                Metadata::default(),
                if item.problem.is_empty() { error.to_string() } else { item.problem },
            ),
        }
    };
    for (field, manifest) in [
        (&mut meta.name, item.manifest_name),
        (&mut meta.author, item.manifest_author),
        (&mut meta.version, item.manifest_version),
        (&mut meta.description, item.manifest_description),
    ] {
        if !manifest.is_empty() {
            *field = manifest;
        }
    }
    let suffixed = disabled(&path);
    let mut switchable = item.mod_id.is_some() && (item.enabled || problem.is_empty());
    if switchable && !item.packaged && item.enabled != suffixed {
        let conflict = other_name(&path, item.enabled).and_then(|other| {
            ensure!(other.symlink_metadata().is_err_and(|e| e.kind() == io::ErrorKind::NotFound),
                en("The other file name is already in use. Resolve the conflict in the mods folder."));
            Ok(())
        });
        if let Err(why) = conflict {
            problem = why.to_string();
            switchable = false;
        }
    }
    let modified = path.symlink_metadata().and_then(|info| info.modified()).ok();
    let last = last_load(records, file, suffixed && !item.packaged, modified);
    let kerosene = super::kerosene::find(root, file, label, &meta);
    let data = item.packaged.then(|| mods::data_dir(root, &path)).flatten();
    let network = item.network;
    let own = item.packaged.then(|| path.parent().and_then(super::icon::Icon::find)).flatten();
    // A build placed before PengVIn's own mods carried their icons.
    let built_in = item.mod_id.as_deref().filter(|_| item.packaged).and_then(crate::mod_builds::spec);
    let icon = own.or_else(|| built_in.map(|spec| super::icon::Icon::built_in(spec.icon)));
    let id = item.mod_id.unwrap_or_default();
    let settings = mods::saved_settings(root, &id);
    Entry { file: file.into(), label, meta, problem, enabled: item.enabled, switchable, last, kerosene, readme, data, network, icon, id, settings }
}

#[derive(Default)]
pub(super) struct Listing {
    pub entries: Vec<Entry>,
    pub problem: String,
}

pub(super) fn list(root: &Path) -> Result<Listing> {
    let inventory = mods::inventory(root)?;
    let records = mods::last_loads(root);
    let mut entries: Vec<_> = inventory.into_iter().map(|item| entry(root, item, &records)).collect();
    entries.sort_by_cached_key(|e| e.file.to_lowercase());
    Ok(Listing { entries, problem: String::new() })
}

fn inspect_path(path: &Path) -> Result<(&'static str, Metadata)> {
    inspect(regular(path)?, path)
}

fn rediscover(root: &Path, relative: &str, wanted: impl Fn(&ModFile) -> bool) -> Result<ModFile> {
    mods::inventory(root)?.into_iter()
        .find(|item| wanted(item) && item.path.strip_prefix(root).ok() == Some(Path::new(relative)))
        .context(en("The mod list changed, so refresh it."))
}

/// What `relative` in `root` is now: its API and metadata, read again from the file.
pub(super) fn inspect_file(root: &Path, relative: &str) -> Result<(&'static str, Metadata)> {
    inspect_path(&rediscover(root, relative, |_| true)?.path)
}

pub(super) fn toggle(root: &Path, relative: &str, enable: bool) -> Result<PathBuf> {
    // Re-discover at click time. Never build a path directly from a UI string or stale profile.
    let item = rediscover(root, relative, |item| item.enabled != enable)?;
    let mod_id = item.mod_id.as_deref().context(en("Rename this file in the file manager."))?;
    let kerosene = enable && super::kerosene::carries_kerosene(&inspect_path(&item.path)?.1);
    let target = if item.packaged {
        item.path.clone()
    } else {
        other_name(&item.path, !enable)?
    };
    if target != item.path {
        renameat_with(CWD, &item.path, CWD, &target, RenameFlags::NOREPLACE)?;
    }
    mods::save_enabled_override(root, mod_id, enable)?;
    if kerosene {
        switch_off_kerosene_but(root, &target)?;
    }
    Ok(target)
}

fn kerosene_on(root: &Path) -> Result<Vec<PathBuf>> {
    Ok(mods::inventory(root)?.into_iter()
        .filter(|item| item.enabled && inspect_path(&item.path)
            .is_ok_and(|(_, meta)| super::kerosene::carries_kerosene(&meta)))
        .map(|item| item.path)
        .collect())
}

fn switch_off_kerosene_but(root: &Path, kept: &Path) -> Result<Vec<PathBuf>> {
    let mut off = Vec::new();
    for path in kerosene_on(root)? {
        if path != kept && let Some(relative) = path.strip_prefix(root).ok().and_then(Path::to_str) {
            toggle(root, relative, false)?;
            off.push(path);
        }
    }
    Ok(off)
}

/// With more than one Kerosene switched on, keeps one and switches the others off: any but
/// PengVIn's old `Kerosene.so`, which nothing updates now.
pub(crate) fn keep_one_kerosene(root: &Path) -> Result<Vec<PathBuf>> {
    let on = kerosene_on(root)?;
    let old = root.join(crate::mod_browser::OLD_KEROSENE[0]);
    match on.as_slice() {
        [] | [_] => Ok(Vec::new()),
        [first, ..] => switch_off_kerosene_but(root, on.iter().find(|path| **path != old).unwrap_or(first)),
    }
}

pub(super) fn import(root: &Path, source: &Path) -> Result<PathBuf> {
    let name = source.file_name().and_then(|v| v.to_str()).context(en("Invalid mod name."))?;
    ensure!(!name.starts_with('.') && !name.chars().any(char::is_control), en("Choose a visible mod file."));
    ensure!(source.extension().and_then(|v| v.to_str()) == Some("so"), en("Choose a native Linux .so mod."));
    let active = root.join(name);
    let disabled = other_name(&active, true)?;
    ensure!(active.symlink_metadata().is_err_and(|e| e.kind() == io::ErrorKind::NotFound),
        en("A mod with this name is already enabled."));
    let input = regular(source)?;
    let size = input.metadata()?.len();
    let mut tmp = NamedTempFile::new_in(root)?;
    let copied = io::copy(&mut input.take(MAX_SIZE + 1), &mut tmp)?;
    ensure!(copied == size && copied <= MAX_SIZE, en("File changed during import."));
    inspect(tmp.reopen()?, &active)?;
    tmp.persist_noclobber(&disabled).context(en("A copy of this mod is already installed."))?;
    Ok(disabled)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switching_names_follow_the_loader_rules() {
        let cases: [(&str, bool, Option<&str>); 4] = [
            ("Kerosene.so", true, Some("Kerosene.so.disabled")),
            ("Kerosene.so.disabled", false, Some("Kerosene.so")),
            ("Kerosene.so", false, Some("Kerosene.so")),
            ("Kerosene.so.disabled", true, Some("Kerosene.so.disabled")),
        ];
        for (path, enabled, want) in cases {
            let got = other_name(Path::new(path), enabled).ok();
            assert_eq!(got.as_deref(), want.map(Path::new), "{path} enabled={enabled}");
        }
    }

    #[test]
    fn a_row_takes_the_record_of_the_name_its_library_loaded_under_while_unchanged() {
        let at = 1_765_749_600;
        let record = |file: &str, error: Option<&str>| LastLoad { file: file.into(), at, error: error.map(Into::into) };
        let records = [
            record("Kerosene.so", None),
            record("pkg/lib.so", None),
            record("Rebuilt.so", Some("old build")),
        ];
        let then = Some(UNIX_EPOCH + std::time::Duration::from_secs(at));
        let later = Some(UNIX_EPOCH + std::time::Duration::from_secs(at + 1));
        let cases = [
            ("Kerosene.so", false, then, Some(0)),
            ("Kerosene.so.disabled", true, then, Some(0)),
            // A package keeps its manifest file name.
            ("pkg/lib.so", false, then, Some(1)),
            ("Fresh.so", false, then, None),
            ("Rebuilt.so", false, later, None),
            ("Rebuilt.so", false, None, Some(2)),
        ];
        for (file, renamed, modified, want) in cases {
            let got = last_load(&records, file, renamed, modified);
            assert_eq!(got, want.map(|i| records[i].clone()), "{file} renamed={renamed} modified={modified:?}");
        }
    }

    #[test]
    fn metadata_is_kept_only_when_short_and_printable() {
        let long = "x".repeat(65);
        let cases = [
            (r#"{"name":"Kerosene","version":"0.2.0"}"#.to_owned(), Some(("Kerosene", "0.2.0"))),
            ("{\"name\":\"Kerosene\"}\0".to_owned(), Some(("Kerosene", ""))),
            (format!(r#"{{"name":"{long}"}}"#), None),
            (r#"{"name":"two\nlines"}"#.to_owned(), None),
            ("not json".to_owned(), None),
        ];
        for (raw, want) in cases {
            let got = Metadata::parse(raw.as_bytes()).map(|m| (m.name, m.version));
            assert_eq!(got, want.map(|(n, v)| (n.to_owned(), v.to_owned())), "{raw:?}");
        }
    }

    #[test]
    fn a_mod_is_renamed_once_and_a_stale_or_unloadable_choice_is_refused() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let mut library = super::super::kerosene::tests::library("Tool", "A");
        let path = root.join("Tool.so");
        std::fs::write(&path, &library).unwrap();
        inspect_file(root, "Tool.so").unwrap();
        let symbol = b"pengvin_mod_entry";
        let at = library.windows(symbol.len()).position(|s| s == symbol).unwrap();
        library[at] = b'_';
        std::fs::write(&path, library).unwrap();
        mods::save_enabled_override(root, "Tool", true).unwrap();
        let steps = [
            ("Tool.so", false, Some("Tool.so.disabled")),
            // The same click again names a file that is no longer there.
            ("Tool.so", false, None),
            // Nothing the title could load is enabled.
            ("Tool.so.disabled", true, None),
        ];
        for (file, enable, want) in steps {
            let got = toggle(root, file, enable).ok();
            assert_eq!(got, want.map(|name| root.join(name)), "{file}");
        }
        let names: Vec<_> = std::fs::read_dir(root)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .filter(|n| n != ".pengvin")
            .collect();
        assert_eq!(names, ["Tool.so.disabled"]);
    }

    #[test]
    fn with_two_kerosenes_on_the_old_build_is_the_one_switched_off() {
        let library = || super::super::kerosene::tests::library("Kerosene", "ACDevkit");
        let [old, _] = crate::mod_browser::OLD_KEROSENE;
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        std::fs::write(root.join(old), library()).unwrap();
        mods::save_enabled_override(root, "Kerosene", true).unwrap();
        let package = root.join("kerosene");
        std::fs::create_dir_all(&package).unwrap();
        std::fs::write(package.join("mod.toml"), "name = 'Kerosene'\nlibrary = 'libkerosene.so'\nenabled = true\n").unwrap();
        std::fs::write(package.join("libkerosene.so"), library()).unwrap();
        mods::save_enabled_override(root, "kerosene", true).unwrap();
        assert_eq!(kerosene_on(root).unwrap().len(), 2);

        assert_eq!(keep_one_kerosene(root).unwrap(), [root.join(old)]);

        assert_eq!(kerosene_on(root).unwrap(), [package.join("libkerosene.so")]);
        assert!(root.join("Kerosene.so.disabled").is_file());
        assert!(keep_one_kerosene(root).unwrap().is_empty(), "one is left");
    }

    #[test]
    fn a_name_the_page_cant_show_gets_a_fixed_row_and_the_rest_stay_usable() {
        use std::os::unix::ffi::OsStrExt;
        let names: [&[u8]; 2] = [b"Bad\xff.so", b"Bad\n.so"];
        for name in names {
            let root = tempfile::tempdir().unwrap();
            let root = root.path();
            std::fs::write(root.join("Tool.so"), super::super::kerosene::tests::library("Tool", "A")).unwrap();
            mods::save_enabled_override(root, "Tool", true).unwrap();
            std::fs::write(root.join(std::ffi::OsStr::from_bytes(name)), b"").unwrap();
            let listing = list(root).unwrap();
            let rows: Vec<_> = listing.entries.iter().map(|e| (e.file.as_str(), e.switchable)).collect();
            assert!(rows.contains(&("Tool.so", true)), "{name:?}: {rows:?}");
            let bad: Vec<_> = listing.entries.iter().filter(|e| e.file != "Tool.so").collect();
            assert_eq!(bad.len(), 1, "{name:?}: {rows:?}");
            assert!(!bad[0].switchable && !bad[0].problem.is_empty(), "{name:?}");
            assert!(!bad[0].file.chars().any(char::is_control), "{name:?}");
        }
    }

    #[test]
    fn refused_imports_leave_nothing_behind() {
        let from = tempfile::tempdir().unwrap();
        let cases: [(&str, &[u8]); 4] = [
            ("notes.txt", b"text"),
            (".hidden.so", b"text"),
            ("Fake.so", b"not an ELF"),
            ("Fake.asi", b"MZ not a PE"),
        ];
        for (name, bytes) in cases {
            let root = tempfile::tempdir().unwrap();
            let source = from.path().join(name);
            std::fs::write(&source, bytes).unwrap();
            assert!(import(root.path(), &source).is_err(), "{name}");
            let left = walk(root.path());
            assert!(left.is_empty(), "{name}: {left:?}");
        }
    }

    fn walk(dir: &Path) -> Vec<PathBuf> {
        let mut found = Vec::new();
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                found.extend(walk(&path));
            } else {
                found.push(path);
            }
        }
        found
    }
}
