//! Loose libraries and optional one-level packages. Resolve everything before dlopen,
//! including disabled dependencies, so a bad graph cannot start half a set of mods.
use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Result, ensure};
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    library: String,
    #[serde(default)]
    requires: Vec<String>,
    enabled: Option<bool>,
}

struct Package {
    path: PathBuf,
    requires: Vec<String>,
}

fn regular(path: &Path) -> bool {
    path.symlink_metadata().is_ok_and(|m| m.is_file())
}

/// A candidate on disk. Enabled means selected for discovery, not successfully loaded.
#[derive(Debug)]
pub struct ModFile {
    pub path: PathBuf,
    pub enabled: bool,
    /// The manifest owns the switch for a packaged library.
    pub packaged: bool,
}

pub struct Inventory {
    pub files: Vec<ModFile>,
    /// Keep the switches usable even when the dependency graph is broken.
    pub problem: Option<String>,
}

/// The launcher's read-only view of both scans. Never opens a shared object.
pub fn inventory(folder: &Path) -> Result<Inventory> {
    let mut view = Inventory {
        files: Vec::new(),
        problem: None,
    };
    let pending = collect(folder, Some(&mut view))?;
    if view.problem.is_none() {
        view.problem = order(pending).err().map(|e| e.to_string());
    }
    view.files.extend(
        super::pe::candidates(folder).map(|(path, enabled)| ModFile {
            path,
            enabled,
            packaged: false,
        }),
    );
    Ok(view)
}

pub(super) fn libraries(folder: &Path) -> Result<Vec<PathBuf>> {
    order(collect(folder, None)?)
}

fn collect(folder: &Path, mut view: Option<&mut Inventory>) -> Result<BTreeMap<OsString, Package>> {
    let mut pending = BTreeMap::new();
    let mut scan = |dir: &Path| discover(dir, &mut pending, view.as_deref_mut());
    scan(folder)?;
    let root_plugins = folder.join("plugins");
    if root_plugins.symlink_metadata().is_ok_and(|m| m.is_dir()) {
        scan(&root_plugins)?;
    }
    let vise = folder.join("vise");
    let plugins = vise.join("plugins");
    if vise.symlink_metadata().is_ok_and(|m| m.is_dir())
        && plugins.symlink_metadata().is_ok_and(|m| m.is_dir())
    {
        scan(&plugins)?;
    }
    Ok(pending)
}

fn discover(
    folder: &Path,
    pending: &mut BTreeMap<OsString, Package>,
    mut view: Option<&mut Inventory>,
) -> Result<()> {
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let path = entry.path();
        let kind = entry.file_type()?;
        let mut enabled = true;
        let (id, package) = if kind.is_file() {
            let name = if view.is_some() && path.extension() == Some(OsStr::new("disabled")) {
                enabled = false;
                Path::new(path.file_stem().unwrap())
            } else {
                &path
            };
            if name.extension() != Some(OsStr::new("so"))
                || (!enabled && name == Path::new("libvise_core.so"))
            {
                continue;
            }
            (
                name.file_stem().unwrap().to_owned(),
                Package {
                    path,
                    requires: Vec::new(),
                },
            )
        } else if kind.is_dir() && regular(&path.join("mod.toml")) {
            let file = path.join("mod.toml");
            let raw = match fs::read_to_string(&file) {
                Ok(s) => s,
                Err(why) => {
                    tracing::warn!(path = %file.display(), %why, "mods: could not read mod.toml; skipping");
                    continue;
                }
            };
            let m: Manifest = match toml::from_str(&raw) {
                Ok(m) => m,
                Err(why) => {
                    tracing::warn!(path = %file.display(), %why, "mods: invalid mod.toml; skipping");
                    continue;
                }
            };
            enabled = m.enabled != Some(false);
            if !enabled && view.is_none() {
                continue;
            }
            let library = path.join(&m.library);
            if !(library.file_name() == Some(OsStr::new(&m.library))
                && library.extension() == Some(OsStr::new("so"))
                && regular(&library))
            {
                tracing::warn!(
                    path = %file.display(),
                    library = %m.library,
                    "mods: expected a local .so in mod.toml; skipping"
                );
                continue;
            }
            (
                entry.file_name(),
                Package {
                    path: library,
                    requires: m.requires,
                },
            )
        } else {
            continue;
        };
        // The VISE core installs a competing interpreter hook from a constructor.
        // Exclude it before resolving dependencies as well as before dlopen.
        if package
            .path
            .file_name()
            .is_some_and(|name| name == "libvise_core.so")
        {
            continue;
        }
        if let Some(view) = &mut view {
            view.files.push(ModFile {
                path: package.path.clone(),
                enabled,
                packaged: kind.is_dir(),
            });
        }
        if enabled && pending.insert(id.clone(), package).is_some() {
            let message = format!("duplicate mod {id:?}");
            let Some(view) = &mut view else {
                anyhow::bail!(message)
            };
            view.problem = Some(message);
        }
    }
    Ok(())
}

fn order(mut pending: BTreeMap<OsString, Package>) -> Result<Vec<PathBuf>> {
    for (id, package) in &pending {
        for required in &package.requires {
            ensure!(
                pending.contains_key(OsStr::new(required)),
                "mod {id:?} requires missing or disabled {required}"
            );
        }
    }
    let mut paths = Vec::new();
    while !pending.is_empty() {
        let Some((id, _)) = pending.iter().find(|(_, p)| {
            p.requires
                .iter()
                .all(|r| !pending.contains_key(OsStr::new(r)))
        }) else {
            anyhow::bail!("mod dependency cycle among {:?}", pending.keys());
        };
        let id = id.clone();
        paths.push(pending.remove(&id).unwrap().path);
    }
    Ok(paths)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inventory_keeps_disabled_files_out_of_both_loaders_and_reports_missing_dependencies() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        for folder in ["plugins", "vise/plugins", "consumer", "off"] {
            fs::create_dir_all(root.join(folder)).unwrap();
        }
        for name in [
            "a.so.disabled",
            "b.so",
            "off/lib.so",
            "consumer/lib.so",
            "vise/plugins/c.so",
            "libvise_core.so.disabled",
            "outside.asi",
            "plugins/_foo.ASI",
            "plugins/bar.dll",
        ] {
            fs::write(root.join(name), []).unwrap();
        }
        fs::write(
            root.join("consumer/mod.toml"),
            "library='lib.so'\nrequires=['a']",
        )
        .unwrap();
        fs::write(root.join("off/mod.toml"), "library='lib.so'\nenabled=false").unwrap();
        std::os::unix::fs::symlink(root.join("b.so"), root.join("alias.so.disabled")).unwrap();
        let listing = inventory(root).unwrap();
        assert!(listing.problem.is_some());
        assert!(libraries(root).is_err());
        let mut disabled: Vec<_> = listing
            .files
            .iter()
            .filter(|f| !f.enabled)
            .map(|f| (f.path.strip_prefix(root).unwrap(), f.packaged))
            .collect();
        disabled.sort();
        assert_eq!(
            disabled,
            [
                (Path::new("a.so.disabled"), false),
                (Path::new("off/lib.so"), true),
                (Path::new("plugins/_foo.ASI"), false),
            ]
        );
        fs::rename(root.join("a.so.disabled"), root.join("a.so")).unwrap();
        let listing = inventory(root).unwrap();
        assert!(listing.problem.is_none());
        let mut selected: Vec<_> = listing
            .files
            .into_iter()
            .filter(|f| f.enabled)
            .map(|f| f.path)
            .collect();
        let mut actual = libraries(root).unwrap();
        actual.extend(super::super::pe::scan(root));
        selected.sort();
        actual.sort();
        assert_eq!(actual, selected);
        assert_eq!(selected.len(), 5);
    }

    #[test]
    fn packages_order_dependencies_and_reject_ambiguous_or_missing_providers() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let a = dir.join("a");
        let z = dir.join("z");
        for package in [&a, &z] {
            fs::create_dir(package).unwrap();
            fs::write(package.join("entry.so"), []).unwrap();
        }
        let manifest = "library='entry.so'\n";
        fs::write(a.join("mod.toml"), format!("{manifest}requires=['z']")).unwrap();
        for invalid in ["enabled=false", "requires=['a']"] {
            fs::write(z.join("mod.toml"), format!("{manifest}{invalid}")).unwrap();
            assert!(libraries(dir).is_err());
        }
        fs::write(z.join("mod.toml"), manifest).unwrap();
        assert_eq!(
            libraries(dir).unwrap(),
            [z.join("entry.so"), a.join("entry.so")]
        );
        fs::write(dir.join("z.so"), []).unwrap();
        assert!(libraries(dir).is_err());
    }

    #[test]
    fn vise_and_native_packages_share_one_dependency_graph_without_the_core() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let plugins = dir.join("vise/plugins");
        fs::create_dir_all(&plugins).unwrap();
        let consumer = dir.join("a");
        fs::create_dir(&consumer).unwrap();
        fs::write(consumer.join("entry.so"), []).unwrap();
        fs::write(
            consumer.join("mod.toml"),
            "library='entry.so'\nrequires=['libvise-luau']",
        )
        .unwrap();
        fs::write(plugins.join("libvise_core.so"), []).unwrap();
        fs::write(plugins.join("libvise-luau.so"), []).unwrap();
        assert_eq!(
            libraries(dir).unwrap(),
            [plugins.join("libvise-luau.so"), consumer.join("entry.so")]
        );
        fs::write(dir.join("libvise-luau.so"), []).unwrap();
        assert!(libraries(dir).is_err());
    }

    #[test]
    fn manifests_never_select_a_library_outside_their_package() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("mod");
        fs::create_dir(&dir).unwrap();
        let outside = root.path().join("other.so");
        fs::write(&outside, []).unwrap();
        std::os::unix::fs::symlink(&outside, dir.join("link.so")).unwrap();
        for file in ["../other.so", "link.so", outside.to_str().unwrap()] {
            fs::write(dir.join("mod.toml"), format!("library='{file}'")).unwrap();
            assert_eq!(
                libraries(root.path()).unwrap(),
                std::slice::from_ref(&outside)
            );
        }
    }
}
