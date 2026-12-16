//! File operations for the launcher's Mods page. Never load a plug-in into the GUI.
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail, ensure};
use object::read::{ReadCache, elf::ElfFile64, pe::PeFile64};
use object::{Architecture, Object, ObjectKind, ObjectSection, ObjectSymbol, SymbolKind};
use pengvin_loader::mods::{self, LastLoad, ModFile};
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
}

fn regular(path: &Path) -> Result<File> {
    let file = File::options().read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(path)?;
    let info = file.metadata()?;
    ensure!(info.is_file() && info.len() <= MAX_SIZE, "Choose a regular file up to 256 MiB.");
    Ok(file)
}

fn native(path: &Path) -> bool {
    path.extension().is_some_and(|s| s == "so" || s == "disabled")
}

fn inspect(file: File, path: &Path) -> Result<(&'static str, Metadata)> {
    // Only fetch header, section and symbol ranges. Do not map a library or call a constructor.
    let bytes = ReadCache::new(file);
    if !native(path) {
        let pe = PeFile64::parse(&bytes).context("Expected a Windows x86-64 DLL.")?;
        ensure!(pe.architecture() == Architecture::X86_64 && pe.kind() == ObjectKind::Dynamic,
            "Expected a Windows x86-64 DLL.");
        let core = path.extension().is_some_and(|s| s.eq_ignore_ascii_case("dll"));
        return Ok((if core { "Windows DLL core" } else { "Windows ASI plug-in" }, Metadata::default()));
    }
    let elf = ElfFile64::<object::LittleEndian, _>::parse(&bytes)
        .context("Expected a Linux x86-64 shared object.")?;
    ensure!(elf.architecture() == Architecture::X86_64 && elf.kind() == ObjectKind::Dynamic,
        "Expected a Linux x86-64 shared object.");
    let mut label = None;
    let mut legacy = false;
    for symbol in elf.dynamic_symbols().filter(|s| s.is_definition() && s.is_global()) {
        let Ok(name) = symbol.name() else { continue };
        let api = match name {
            "pengvin_mod_v2" => "PengVIn v2",
            "pengvin_mod_v1" => "PengVIn v1",
            "shvi_plugin_load" => "ScriptHook-VI",
            "vicehook_init" | "vh_plugin_init" => "ViceHook",
            "vise_plugin_init" => "VISE",
            "pengvin_mod_load_v1" => { legacy = true; continue; }
            _ => continue,
        };
        ensure!(symbol.kind() == SymbolKind::Text, "The mod entry point must be a function.");
        label.get_or_insert(api);
    }
    let Some(label) = label else {
        if legacy {
            bail!("Built for an old PengVIn and will not load.");
        }
        bail!("Not a mod the title can load.");
    };
    let meta = elf.section_by_name(".pengvin.mod")
        .filter(|section| section.size() <= 4096)
        .and_then(|section| section.data().ok())
        .and_then(Metadata::parse).unwrap_or_default();
    Ok((label, meta))
}

// The loader ignores a .disabled suffix for loose native files and an underscore
// prefix for PE files. Never rename a packaged library behind its manifest.
pub(super) fn other_name(path: &Path, enabled: bool) -> Result<PathBuf> {
    let file = path.file_name().and_then(|s| s.to_str()).context("Invalid file name.")?;
    if native(path) {
        return Ok(if enabled { path.with_added_extension("disabled") } else { path.with_extension("") });
    }
    if enabled {
        return Ok(path.with_file_name(format!("_{file}")));
    }
    let name = file.strip_prefix('_').context("Missing disabled prefix.")?;
    ensure!(!name.starts_with(['.', '_']) && Path::new(name).extension().is_some(),
        "Remove extra leading underscores or dots in the file manager.");
    Ok(path.with_file_name(name))
}

/// The record of `file` from the last start. A disabled file loaded under its enabled name;
/// a file written after that start is not the one recorded.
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
            label: "Check file",
            meta: Metadata::default(),
            problem: "Rename this file in the file manager.".into(),
            enabled: item.enabled,
            switchable: false,
            last: None,
            kerosene: None,
            readme: None,
        };
    };
    let inspection = regular(&path).and_then(|f| inspect(f, &path));
    let (label, meta, mut problem) = match inspection {
        Ok((label, meta)) => (label, meta, String::new()),
        Err(error) => ("Check file", Metadata::default(), error.to_string()),
    };
    let mut switchable = item.enabled || problem.is_empty();
    if switchable && !item.packaged {
        let conflict = other_name(&path, item.enabled).and_then(|other| {
            ensure!(other.symlink_metadata().is_err_and(|e| e.kind() == io::ErrorKind::NotFound),
                "The other file name is already in use. Resolve the conflict in the mods folder.");
            Ok(())
        });
        if let Err(why) = conflict {
            problem = why.to_string();
            switchable = false;
        }
    }
    let modified = path.symlink_metadata().and_then(|info| info.modified()).ok();
    let last = last_load(records, file, !item.enabled && !item.packaged, modified);
    let kerosene = super::kerosene::find(root, file, label, &meta);
    Entry { file: file.into(), label, meta, problem, enabled: item.enabled, switchable, last, kerosene, readme }
}

#[derive(Default)]
pub(super) struct Listing {
    pub entries: Vec<Entry>,
    pub problem: String,
}

pub(super) fn list(root: &Path) -> Result<Listing> {
    let inventory = mods::inventory(root)?;
    let records = mods::last_loads(root);
    let mut entries: Vec<_> = inventory.files.into_iter().map(|item| entry(root, item, &records)).collect();
    entries.sort_by_cached_key(|e| e.file.to_lowercase());
    Ok(Listing { entries, problem: inventory.problem.unwrap_or_default() })
}

/// What `relative` in `root` is now: its API and metadata, read again from the file.
pub(super) fn inspect_file(root: &Path, relative: &str) -> Result<(&'static str, Metadata)> {
    let item = mods::inventory(root)?.files.into_iter()
        .find(|item| item.path.strip_prefix(root).ok() == Some(Path::new(relative)))
        .context("The mod list changed, so refresh it.")?;
    inspect(regular(&item.path)?, &item.path)
}

pub(super) fn toggle(root: &Path, relative: &str, enable: bool) -> Result<PathBuf> {
    // Re-discover at click time, including the plugins/ fallback. Never build a
    // path to rename directly from a UI string or stale profile.
    let item = mods::inventory(root)?.files.into_iter()
        .find(|item| item.enabled != enable &&
              item.path.strip_prefix(root).ok() == Some(Path::new(relative)))
        .context("The mod list changed, so refresh it.")?;
    if enable {
        inspect(regular(&item.path)?, &item.path)?;
    }
    if item.packaged {
        set_package_enabled(&item, enable)?;
        return Ok(item.path);
    }
    let target = other_name(&item.path, item.enabled)?;
    renameat_with(CWD, &item.path, CWD, &target, RenameFlags::NOREPLACE)?;
    Ok(target)
}

// The package's manifest owns its switch. Keep library names, dependencies,
// comments and file permissions intact, and refuse a stale selection.
fn set_package_enabled(item: &ModFile, enable: bool) -> Result<()> {
    let folder = item.path.parent().context("Missing package folder.")?;
    let path = folder.join("mod.toml");
    let mut file = regular(&path)?;
    let permissions = file.metadata()?.permissions();
    let mut original = String::new();
    file.read_to_string(&mut original)?;
    let mut document: toml_edit::DocumentMut = original.parse()?;
    ensure!(document.get("library").and_then(toml_edit::Item::as_str)
        == item.path.file_name().and_then(|name| name.to_str())
        && document.get("enabled").and_then(toml_edit::Item::as_bool).unwrap_or(true) == item.enabled,
        "The mod list changed, so refresh it.");
    if let Some(value) = document.get_mut("enabled").and_then(toml_edit::Item::as_value_mut) {
        let decor = value.decor().clone();
        *value = toml_edit::Value::from(enable);
        *value.decor_mut() = decor;
    } else {
        document["enabled"] = toml_edit::value(enable);
    }
    let mut temporary = NamedTempFile::new_in(folder)?;
    temporary.write_all(document.to_string().as_bytes())?;
    temporary.as_file().set_permissions(permissions)?;
    temporary.as_file().sync_all()?;
    let mut current = String::new();
    regular(&path)?.read_to_string(&mut current)?;
    ensure!(current == original, "The mod settings changed, so refresh them.");
    temporary.persist(&path)?;
    Ok(())
}

pub(super) fn import(root: &Path, source: &Path) -> Result<PathBuf> {
    let name = source.file_name().and_then(|v| v.to_str()).context("Invalid mod name.")?;
    ensure!(!name.starts_with('.') && !name.chars().any(char::is_control), "Choose a visible mod file.");
    let dir = match source.extension().and_then(|v| v.to_str()) {
        Some("so") if name != "libvise_core.so" => root.to_owned(),
        Some(ext) if ext.eq_ignore_ascii_case("asi") || ext.eq_ignore_ascii_case("dll") => {
            ensure!(!name.starts_with('_'), "Choose a file without a disabled prefix.");
            mods::plugins_dir(root)
        }
        _ => bail!("Choose a .so, .asi or .dll plug-in."),
    };
    let active = dir.join(name);
    let disabled = other_name(&active, true)?;
    ensure!(active.symlink_metadata().is_err_and(|e| e.kind() == io::ErrorKind::NotFound),
        "A mod with this name is already enabled.");
    let input = regular(source)?;
    let size = input.metadata()?.len();
    let mut tmp = NamedTempFile::new_in(&dir)?;
    let copied = io::copy(&mut input.take(MAX_SIZE + 1), &mut tmp)?;
    ensure!(copied == size && copied <= MAX_SIZE, "File changed during import.");
    inspect(tmp.reopen()?, &active)?;
    tmp.persist_noclobber(&disabled).context("A copy of this mod is already installed.")?;
    Ok(disabled)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switching_names_follow_the_loader_rules() {
        let cases: [(&str, bool, Option<&str>); 7] = [
            ("SixM.so", true, Some("SixM.so.disabled")),
            ("SixM.so.disabled", false, Some("SixM.so")),
            ("plugins/Menu.asi", true, Some("plugins/_Menu.asi")),
            ("plugins/_Menu.asi", false, Some("plugins/Menu.asi")),
            ("plugins/Core.dll", true, Some("plugins/_Core.dll")),
            ("plugins/__Menu.asi", false, None),
            ("plugins/_Menu", false, None),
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
            record("SixM.so", None),
            record("plugins/Menu.asi", Some("refused")),
            record("pkg/lib.so", None),
            record("Rebuilt.so", Some("old build")),
        ];
        let then = Some(UNIX_EPOCH + std::time::Duration::from_secs(at));
        let later = Some(UNIX_EPOCH + std::time::Duration::from_secs(at + 1));
        let cases = [
            ("SixM.so", false, then, Some(0)),
            ("SixM.so.disabled", true, then, Some(0)),
            ("plugins/_Menu.asi", true, then, Some(1)),
            // A package is switched in its manifest and keeps its file name.
            ("pkg/lib.so", false, then, Some(2)),
            ("plugins/SixM.so", false, then, None),
            ("Fresh.so", false, then, None),
            ("Rebuilt.so", false, later, None),
            ("Rebuilt.so", false, None, Some(3)),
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
            (r#"{"name":"SixM Linux","version":"0.2.0"}"#.to_owned(), Some(("SixM Linux", "0.2.0"))),
            ("{\"name\":\"SixM\"}\0".to_owned(), Some(("SixM", ""))),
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
        // A real x86-64 ELF, but without a mod entry point.
        std::fs::copy(std::env::current_exe().unwrap(), root.join("Tool.so")).unwrap();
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
        let names: Vec<_> = std::fs::read_dir(root).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(names, ["Tool.so.disabled"]);
    }

    #[test]
    fn packaged_switch_keeps_library_dependencies_comments_and_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let package = root.path().join("spotify-radio");
        std::fs::create_dir(&package).unwrap();
        let library = package.join("radio.so");
        // Disabling a broken library must remain possible. Enabling it through
        // the UI must still go through ELF validation.
        std::fs::write(&library, b"broken").unwrap();
        let manifest = package.join("mod.toml");
        let original = "# Station\nlibrary = 'radio.so'\nrequires = ['other']\nenabled = true # Keep this\n";
        std::fs::write(&manifest, original).unwrap();
        std::fs::set_permissions(&manifest, std::fs::Permissions::from_mode(0o640)).unwrap();
        assert!(list(root.path()).unwrap().entries[0].switchable);
        assert_eq!(toggle(root.path(), "spotify-radio/radio.so", false).unwrap(), library);
        assert_eq!(std::fs::read_to_string(&manifest).unwrap(), original.replace("true", "false"));
        assert_eq!(std::fs::metadata(&manifest).unwrap().permissions().mode() & 0o777, 0o640);
        assert_eq!(std::fs::read(&library).unwrap(), b"broken");
        assert!(toggle(root.path(), "spotify-radio/radio.so", false).is_err());
        assert!(toggle(root.path(), "spotify-radio/radio.so", true).is_err());
        let item = mods::inventory(root.path()).unwrap().files.remove(0);
        assert!(!item.enabled && item.packaged);
        set_package_enabled(&item, true).unwrap();
        assert_eq!(std::fs::read_to_string(&manifest).unwrap(), original);
        assert!(mods::inventory(root.path()).unwrap().files[0].enabled);
        assert!(set_package_enabled(&item, true).is_err());
    }

    #[test]
    fn packaged_switch_inserts_missing_enabled_and_refuses_redirected_manifests() {
        let root = tempfile::tempdir().unwrap();
        let library = root.path().join("radio.so");
        let manifest = root.path().join("mod.toml");
        let item = ModFile { path: library, enabled: true, packaged: true };
        std::fs::write(&manifest, "library='radio.so'\n").unwrap();
        set_package_enabled(&item, false).unwrap();
        let document: toml::Value = toml::from_str(&std::fs::read_to_string(&manifest).unwrap()).unwrap();
        assert_eq!(document["enabled"].as_bool(), Some(false));
        std::fs::write(&manifest, "library='another.so'\n").unwrap();
        assert!(set_package_enabled(&item, false).is_err());
        std::fs::remove_file(&manifest).unwrap();
        let outside = root.path().join("outside.toml");
        std::fs::write(&outside, "library='radio.so'\n").unwrap();
        std::os::unix::fs::symlink(&outside, &manifest).unwrap();
        assert!(set_package_enabled(&item, false).is_err());
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), "library='radio.so'\n");
    }

    #[test]
    fn a_name_the_page_cant_show_gets_a_fixed_row_and_the_rest_stay_usable() {
        use std::os::unix::ffi::OsStrExt;
        let names: [&[u8]; 3] = [b"Bad\xff.so", b"Bad\n.so", b"plugins/Bad\x07.asi"];
        for name in names {
            let root = tempfile::tempdir().unwrap();
            let root = root.path();
            std::fs::create_dir(root.join("plugins")).unwrap();
            std::fs::copy(std::env::current_exe().unwrap(), root.join("Tool.so")).unwrap();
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
