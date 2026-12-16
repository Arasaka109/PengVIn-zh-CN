use std::path::{Path, PathBuf};

use pengvin_loader::mods::{
    BuiltinMod, discover_packages_with_builtins, has_legacy_enabled_entries, migrate_legacy_state,
};
use serde::Deserialize;

struct BuiltinSpec {
    id: &'static str,
    name: &'static str,
    version: &'static str,
    author: &'static str,
    description: &'static str,
    library: &'static str,
}

const BUILTINS: &[BuiltinSpec] = &[
    BuiltinSpec {
        id: "cheat-menu",
        name: "Cheat Menu",
        version: "0.1.0",
        author: "PengVIn",
        description: "F11 in-title cheat menu for time, weather, teleports, vehicles, wallet, god mode, and noclip.",
        library: "libcheat_menu.so",
    },
    BuiltinSpec {
        id: "villain-wear",
        name: "Villain Wear",
        version: "0.1.0",
        author: "Villain-GH",
        description: "In-title wardrobe studio, appearance editor, animation wheel, and protagonist swap.",
        library: "libvillain_wear.so",
    },
];

#[derive(Default, Deserialize)]
struct ManifestMetadata {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    author: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    requires: Vec<String>,
}

/// Locates PengVIn's built-in mods relative to the running executable and repository checkout.
pub fn locate() -> Vec<BuiltinMod> {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf));
    // A checkout, not the data home of an install: that one has a `mods` folder (the player's) and a
    // `target` folder (the installer's, holding builds of other releases) too, but no Cargo.toml.
    let checkout = |root: &&Path| root.join("mods").is_dir() && root.join("Cargo.toml").is_file();
    let repo_root = exe_dir
        .as_deref()
        .and_then(|dir| dir.parent().and_then(Path::parent))
        .filter(checkout)
        .map(Path::to_path_buf)
        .or_else(|| {
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .parent()
                .and_then(Path::parent)
                .filter(checkout)
                .map(Path::to_path_buf)
        });
    locate_from(exe_dir.as_deref(), repo_root.as_deref())
}

pub(crate) fn locate_from(exe_dir: Option<&Path>, repo_root: Option<&Path>) -> Vec<BuiltinMod> {
    BUILTINS
        .iter()
        .map(|spec| locate_one(spec, exe_dir, repo_root))
        .collect()
}

fn locate_one(
    spec: &BuiltinSpec,
    exe_dir: Option<&Path>,
    repo_root: Option<&Path>,
) -> BuiltinMod {
    let mut found: Option<(PathBuf, PathBuf)> = None;

    if let Some(exe_dir) = exe_dir {
        let dir = exe_dir.join("mods").join(spec.id);
        let lib = dir.join(spec.library);
        if lib.is_file() {
            found = Some((dir, lib));
        }
    }

    if found.is_none()
        && let Some(exe_dir) = exe_dir
    {
        let lib = exe_dir.join(spec.library);
        if lib.is_file() {
            let dir = repo_root
                .map(|root| root.join("mods").join(spec.id))
                .filter(|dir| dir.is_dir())
                .unwrap_or_else(|| exe_dir.join("mods").join(spec.id));
            found = Some((dir, lib));
        }
    }

    if found.is_none()
        && let Some(repo_root) = repo_root
    {
        let dir = repo_root.join("mods").join(spec.id);
        for candidate in [
            repo_root.join("target").join("release").join(spec.library),
            repo_root.join("target").join("quick").join(spec.library),
            repo_root.join("target").join("debug").join(spec.library),
            dir.join(spec.library),
            dir.join("target").join("release").join(spec.library),
            dir.join("target").join("debug").join(spec.library),
        ] {
            if candidate.is_file() {
                found = Some((dir.clone(), candidate));
                break;
            }
        }
    }

    let (dir, library, missing_reason) = match found {
        Some((dir, lib)) => (dir, Some(lib), None),
        None => {
            let fallback_dir = repo_root
                .map(|root| root.join("mods").join(spec.id))
                .filter(|dir| dir.is_dir())
                .or_else(|| exe_dir.map(|dir| dir.join("mods").join(spec.id)))
                .unwrap_or_else(|| PathBuf::from("mods").join(spec.id));
            (
                fallback_dir,
                None,
                Some(format!("Build mods/{} to enable this built-in mod.", spec.id)),
            )
        }
    };

    let manifest = read_manifest(&dir.join("mod.toml"));
    let pick = |opt: Option<String>, fallback: &str| {
        opt.filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| fallback.to_owned())
    };

    BuiltinMod {
        id: spec.id.to_owned(),
        name: pick(manifest.name, spec.name),
        version: pick(manifest.version, spec.version),
        author: pick(manifest.author, spec.author),
        description: pick(manifest.description, spec.description),
        dir,
        library,
        missing_reason,
        requires: manifest.requires,
    }
}

fn read_manifest(path: &Path) -> ManifestMetadata {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|raw| toml::from_str::<ManifestMetadata>(&raw).ok())
        .unwrap_or_default()
}

/// The mods folder `title.mods` names, while a mod in it or a built-in one switched on in it
/// would load. `None` turns every mod off, built-in ones included.
pub fn loaded_root<'a>(mods: Option<&'a Path>, builtins: &[BuiltinMod]) -> Option<&'a Path> {
    mods.filter(|root| !discover_packages_with_builtins(root, builtins).load_order.is_empty())
}

/// The library cargo builds for the built-in `id`.
#[cfg(feature = "launcher")]
pub fn library(id: &str) -> Option<&'static str> {
    BUILTINS.iter().find(|spec| spec.id == id).map(|spec| spec.library)
}

/// Whether the built-in `id` is switched on in the mods folder `root`, built or not.
#[cfg(feature = "launcher")]
pub fn switched_on(root: &Path, id: &str) -> bool {
    discover_packages_with_builtins(root, &locate())
        .all
        .iter()
        .any(|found| found.id == id && found.enabled)
}

/// Returns whether any mod (user or built-in) is enabled and ready to load from `mods`.
pub fn has_enabled_mods(mods: Option<&Path>) -> bool {
    loaded_root(mods, &locate()).is_some()
}

const MAX_MIGRATE_FILE_BYTES: u64 = 16 * 1024 * 1024;
const VW_MIGRATED_MARKER: &str = ".migrated";

/// One-time migration from pre-native-loader `main`:
/// 1. Copies user-written Villain Wear files (saved looks, settings, eye colours, `vicky-swap.ini`,
///    material overrides, character exports) once from a custom `title.villain_wear_dir` and/or
///    `<saves>/villain-wear/` into `<mods>/.pengvin/data/villain-wear/` without overwriting
///    anything already present, recording `.migrated` so later deletions stay deleted.
/// 2. When `<mods>/.pengvin/state.toml` does not exist yet and legacy signals are present,
///    seeds it once with every library/package `main` would have loaded switched on plus
///    `villain-wear` / `cheat-menu` from the retired settings.
pub fn migrate_legacy_setup(
    mods_root: &Path,
    default_mods: &Path,
    saves_dir: &Path,
    game_configured: bool,
    prefs: &crate::settings::LegacyModPrefs,
) {
    let can_seed_root = mods_root.is_dir() || mods_root == default_mods;
    if !can_seed_root {
        return;
    }

    let legacy_saves_vw = saves_dir.join("villain-wear");
    let has_legacy_saves = game_configured && legacy_saves_vw.is_dir();
    let custom_vw = prefs.villain_wear_dir.as_deref().filter(|p| p.is_dir());

    // 1. Copy missing Villain Wear user-written files once into `.pengvin/data/villain-wear/`.
    let target_vw = mods_root.join(".pengvin/data/villain-wear");
    let vw_marker = target_vw.join(VW_MIGRATED_MARKER);
    if (custom_vw.is_some() || has_legacy_saves) && vw_marker.symlink_metadata().is_err() {
        if let Some(custom) = custom_vw {
            copy_missing_villain_wear_user_files(custom, &target_vw);
        }
        if has_legacy_saves {
            copy_missing_villain_wear_user_files(&legacy_saves_vw, &target_vw);
        }
        if std::fs::create_dir_all(&target_vw).is_ok() {
            let _ = std::fs::write(&vw_marker, b"");
        }
    }

    // 2. Seed `.pengvin/state.toml` once if upgrading from main.
    if mods_root.join(".pengvin/state.toml").symlink_metadata().is_ok() {
        return;
    }
    let has_legacy_mods = mods_root.is_dir() && has_legacy_enabled_entries(mods_root);
    let has_legacy_prefs = prefs.has_any();
    if !has_legacy_mods && !has_legacy_prefs && !has_legacy_saves {
        return;
    }

    let vw_on = match prefs.villain_wear {
        Some(explicit) => explicit,
        None => has_legacy_saves || (game_configured && prefs.config_found),
    };
    let cm_on = prefs.cheat_menu.unwrap_or(false);
    if let Err(why) = migrate_legacy_state(mods_root, &[("villain-wear", vw_on), ("cheat-menu", cm_on)]) {
        tracing::warn!(root = %mods_root.display(), %why, "mods: failed migrating legacy state.toml");
    }
}

fn is_migratable_vw_file(name: &str) -> bool {
    if name.starts_with('.')
        || name.eq_ignore_ascii_case("villain-wear-styles.tsv")
        || name.eq_ignore_ascii_case("villain-wear-probe-journal.txt")
    {
        return false;
    }
    Path::new(name)
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            ext.eq_ignore_ascii_case("txt")
                || ext.eq_ignore_ascii_case("ini")
                || ext.eq_ignore_ascii_case("tsv")
        })
}

fn copy_missing_regular_file(src: &Path, dst: &Path) {
    if dst.symlink_metadata().is_ok() {
        return;
    }
    let Ok(meta) = src.symlink_metadata() else {
        return;
    };
    if !meta.is_file() || meta.len() > MAX_MIGRATE_FILE_BYTES {
        return;
    }
    if let Some(parent) = dst.parent()
        && std::fs::create_dir_all(parent).is_err()
    {
        return;
    }
    let _ = std::fs::copy(src, dst);
}

fn copy_missing_villain_wear_user_files(src_dir: &Path, dst_dir: &Path) {
    if let (Ok(a), Ok(b)) = (std::fs::canonicalize(src_dir), std::fs::canonicalize(dst_dir))
        && a == b
    {
        return;
    }
    let Ok(entries) = std::fs::read_dir(src_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        let path = entry.path();
        let Ok(meta) = path.symlink_metadata() else {
            continue;
        };
        if meta.is_file() && is_migratable_vw_file(name_str) {
            copy_missing_regular_file(&path, &dst_dir.join(name_str));
        } else if meta.is_dir() && name_str == "villain-wear-characters" {
            let Ok(chars) = std::fs::read_dir(&path) else {
                continue;
            };
            let dst_chars = dst_dir.join(name_str);
            for child in chars.flatten() {
                let child_name = child.file_name();
                let Some(child_str) = child_name.to_str() else {
                    continue;
                };
                if is_migratable_vw_file(child_str) {
                    copy_missing_regular_file(&child.path(), &dst_chars.join(child_str));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn by_id<'a>(mods: &'a [BuiltinMod], id: &str) -> &'a BuiltinMod {
        mods.iter()
            .find(|m| m.id == id)
            .unwrap_or_else(|| panic!("expected built-in mod '{id}'"))
    }

    #[test]
    fn locate_from_prefers_installed_layout_over_repo_and_release_over_debug() {
        let tmp = tempfile::tempdir().unwrap();
        let exe_dir = tmp.path().join("installed");
        let repo_root = tmp.path().join("repo");

        // Installed cheat-menu next to exe takes precedence over repo copies.
        let installed_cheat = exe_dir.join("mods/cheat-menu");
        fs::create_dir_all(&installed_cheat).unwrap();
        fs::write(installed_cheat.join("libcheat_menu.so"), b"").unwrap();
        fs::write(
            installed_cheat.join("mod.toml"),
            "name = 'Installed Cheat Menu'\nversion = '9.9.9'\nlibrary = 'libcheat_menu.so'\n",
        )
        .unwrap();

        let repo_cheat = repo_root.join("mods/cheat-menu");
        fs::create_dir_all(repo_cheat.join("target/release")).unwrap();
        fs::write(repo_cheat.join("target/release/libcheat_menu.so"), b"").unwrap();

        // Repo villain-wear has both release and debug builds; release wins.
        let repo_wear = repo_root.join("mods/villain-wear");
        fs::create_dir_all(repo_wear.join("target/release")).unwrap();
        fs::create_dir_all(repo_wear.join("target/debug")).unwrap();
        fs::write(repo_wear.join("target/release/libvillain_wear.so"), b"").unwrap();
        fs::write(repo_wear.join("target/debug/libvillain_wear.so"), b"").unwrap();
        fs::write(
            repo_wear.join("mod.toml"),
            "name = 'Villain Wear'\nversion = '0.2.0'\nauthor = 'Villain-GH'\nlibrary = 'libvillain_wear.so'\n",
        )
        .unwrap();

        let found = locate_from(Some(&exe_dir), Some(&repo_root));
        let cheat = by_id(&found, "cheat-menu");
        assert_eq!(cheat.name, "Installed Cheat Menu");
        assert_eq!(cheat.version, "9.9.9");
        assert_eq!(cheat.author, "PengVIn");
        assert_eq!(cheat.dir, installed_cheat);
        assert_eq!(
            cheat.library.as_deref(),
            Some(installed_cheat.join("libcheat_menu.so").as_path())
        );
        assert!(cheat.missing_reason.is_none());

        let wear = by_id(&found, "villain-wear");
        assert_eq!(wear.version, "0.2.0");
        assert_eq!(wear.dir, repo_wear);
        assert_eq!(
            wear.library.as_deref(),
            Some(repo_wear.join("target/release/libvillain_wear.so").as_path())
        );
        assert!(wear.missing_reason.is_none());

        // Removing release falls back to debug.
        fs::remove_file(repo_wear.join("target/release/libvillain_wear.so")).unwrap();
        let fallback = locate_from(Some(&exe_dir), Some(&repo_root));
        let wear_dbg = by_id(&fallback, "villain-wear");
        assert_eq!(
            wear_dbg.library.as_deref(),
            Some(repo_wear.join("target/debug/libvillain_wear.so").as_path())
        );
    }

    #[test]
    fn locate_from_reports_missing_reason_when_libraries_are_not_built() {
        let tmp = tempfile::tempdir().unwrap();
        let repo_root = tmp.path().join("repo");
        fs::create_dir_all(repo_root.join("mods/cheat-menu")).unwrap();
        fs::create_dir_all(repo_root.join("mods/villain-wear")).unwrap();

        let found = locate_from(None, Some(&repo_root));
        assert_eq!(found.len(), 2);
        for id in ["cheat-menu", "villain-wear"] {
            let entry = by_id(&found, id);
            assert!(entry.library.is_none(), "{id}");
            assert_eq!(
                entry.missing_reason.as_deref(),
                Some(format!("Build mods/{id} to enable this built-in mod.").as_str())
            );
            assert_eq!(entry.dir, repo_root.join("mods").join(id));
        }
    }

    #[test]
    fn locate_from_finds_workspace_built_libraries_beside_executable() {
        let tmp = tempfile::tempdir().unwrap();
        let exe_dir = tmp.path().join("target/release");
        let repo_root = tmp.path().join("repo");
        fs::create_dir_all(&exe_dir).unwrap();
        fs::create_dir_all(repo_root.join("mods/cheat-menu")).unwrap();
        fs::create_dir_all(repo_root.join("mods/villain-wear")).unwrap();
        fs::write(exe_dir.join("libcheat_menu.so"), b"").unwrap();
        fs::write(exe_dir.join("libvillain_wear.so"), b"").unwrap();
        fs::write(
            repo_root.join("mods/villain-wear/mod.toml"),
            "name = 'Villain Wear'\nversion = '0.3.0'\nlibrary = 'libvillain_wear.so'\n",
        )
        .unwrap();

        let found = locate_from(Some(&exe_dir), Some(&repo_root));
        let wear = by_id(&found, "villain-wear");
        assert_eq!(wear.dir, repo_root.join("mods/villain-wear"));
        assert_eq!(
            wear.library.as_deref(),
            Some(exe_dir.join("libvillain_wear.so").as_path())
        );
        assert_eq!(wear.version, "0.3.0");
        assert!(wear.missing_reason.is_none());

        let cheat = by_id(&found, "cheat-menu");
        assert_eq!(
            cheat.library.as_deref(),
            Some(exe_dir.join("libcheat_menu.so").as_path())
        );
        assert!(cheat.missing_reason.is_none());
    }

    #[test]
    fn migrate_legacy_setup_preserves_enabled_mods_and_copies_villain_wear_user_files() {
        let tmp = tempfile::tempdir().unwrap();
        let mods = tmp.path().join("mods");
        let saves = tmp.path().join("saves");
        let legacy_vw = saves.join("villain-wear");
        let custom_vw = tmp.path().join("custom-vw");
        fs::create_dir_all(&mods).unwrap();
        fs::create_dir_all(legacy_vw.join("villain-wear-characters")).unwrap();
        fs::create_dir_all(legacy_vw.join("villain-wear-meshpatch")).unwrap();
        fs::create_dir_all(&custom_vw).unwrap();

        // Pre-existing mods on main
        fs::write(mods.join("Kerosene.so"), b"elf").unwrap();
        fs::write(mods.join("villain_fps.so"), b"elf").unwrap();
        fs::write(mods.join("Off.so.disabled"), b"elf").unwrap();
        fs::create_dir_all(mods.join("NSFWear")).unwrap();
        fs::write(mods.join("NSFWear/libnsfwear.so"), b"elf").unwrap();

        // Legacy user-written files in default saves/villain-wear and custom villain_wear_dir
        fs::write(legacy_vw.join("villain-wear-looks-lucia.txt"), "from-saves").unwrap();
        fs::write(legacy_vw.join("villain-wear-eye-colours.txt"), "eyes-saves").unwrap();
        fs::write(legacy_vw.join("villain-wear-mat-colours.txt"), "mats-saves").unwrap();
        fs::write(legacy_vw.join("villain-wear-characters/hero.txt"), "char").unwrap();
        fs::write(legacy_vw.join("villain-wear-styles.tsv"), "big-pack").unwrap();
        fs::write(legacy_vw.join("villain-wear-meshpatch/index.tsv"), "mesh").unwrap();
        fs::write(legacy_vw.join("villain-wear.log"), "log").unwrap();
        // Custom dir overrides overlapping files (copied first) and adds vicky-swap.ini
        fs::write(custom_vw.join("villain-wear-looks-lucia.txt"), "from-custom").unwrap();
        fs::write(custom_vw.join("vicky-swap.ini"), "slot=1").unwrap();

        // Pre-existing file in new data dir must never be overwritten
        let new_vw = mods.join(".pengvin/data/villain-wear");
        fs::create_dir_all(&new_vw).unwrap();
        fs::write(new_vw.join("villain-wear-mat-colours.txt"), "already-migrated").unwrap();

        let prefs = crate::settings::LegacyModPrefs {
            villain_wear: Some(true),
            cheat_menu: Some(true),
            villain_wear_dir: Some(custom_vw.clone()),
            config_found: true,
        };
        migrate_legacy_setup(&mods, &mods, &saves, true, &prefs);

        // User-written files copied with custom > saves priority, never clobbering existing files.
        assert_eq!(
            fs::read_to_string(new_vw.join("villain-wear-looks-lucia.txt")).unwrap(),
            "from-custom"
        );
        assert_eq!(
            fs::read_to_string(new_vw.join("vicky-swap.ini")).unwrap(),
            "slot=1"
        );
        assert_eq!(
            fs::read_to_string(new_vw.join("villain-wear-eye-colours.txt")).unwrap(),
            "eyes-saves"
        );
        assert_eq!(
            fs::read_to_string(new_vw.join("villain-wear-mat-colours.txt")).unwrap(),
            "already-migrated"
        );
        assert_eq!(
            fs::read_to_string(new_vw.join("villain-wear-characters/hero.txt")).unwrap(),
            "char"
        );
        // Asset pack and logs are NOT duplicated into .pengvin/data/villain-wear.
        assert!(!new_vw.join("villain-wear-styles.tsv").exists());
        assert!(!new_vw.join("villain-wear-meshpatch").exists());
        assert!(!new_vw.join("villain-wear.log").exists());

        // state.toml seeded with all active mods + both built-ins
        let state = fs::read_to_string(mods.join(".pengvin/state.toml")).unwrap();
        assert!(state.contains("Kerosene = true"), "{state}");
        assert!(state.contains("villain_fps = true"), "{state}");
        assert!(state.contains("NSFWear = true"), "{state}");
        assert!(state.contains("villain-wear = true"), "{state}");
        assert!(state.contains("cheat-menu = true"), "{state}");
        assert!(!state.contains("Off = true"), "{state}");
        assert!(new_vw.join(VW_MIGRATED_MARKER).is_file());

        // Clearing/deleting migrated files must persist across subsequent runs.
        fs::remove_file(new_vw.join("vicky-swap.ini")).unwrap();
        fs::remove_file(new_vw.join("villain-wear-characters/hero.txt")).unwrap();
        migrate_legacy_setup(&mods, &mods, &saves, true, &prefs);
        assert!(!new_vw.join("vicky-swap.ini").exists());
        assert!(!new_vw.join("villain-wear-characters/hero.txt").exists());
    }

    #[test]
    fn migrate_legacy_setup_leaves_fresh_install_disabled() {
        let tmp = tempfile::tempdir().unwrap();
        let mods = tmp.path().join("mods");
        let saves = tmp.path().join("saves");
        fs::create_dir_all(&mods).unwrap();
        fs::write(mods.join("Kerosene.so.disabled"), b"elf").unwrap();

        migrate_legacy_setup(
            &mods,
            &mods,
            &saves,
            false,
            &crate::settings::LegacyModPrefs::default(),
        );
        assert!(!mods.join(".pengvin/state.toml").exists());
    }
}
