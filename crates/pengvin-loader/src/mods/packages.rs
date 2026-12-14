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

pub(super) fn libraries(folder: &Path) -> Result<Vec<PathBuf>> {
    let mut pending = BTreeMap::new();
    discover(folder, &mut pending)?;
    let root_plugins = folder.join("plugins");
    if root_plugins.symlink_metadata().is_ok_and(|m| m.is_dir()) {
        discover(&root_plugins, &mut pending)?;
    }
    let vise = folder.join("vise");
    let plugins = vise.join("plugins");
    if vise.symlink_metadata().is_ok_and(|m| m.is_dir())
        && plugins.symlink_metadata().is_ok_and(|m| m.is_dir())
    {
        discover(&plugins, &mut pending)?;
    }
    order(pending)
}

fn discover(folder: &Path, pending: &mut BTreeMap<OsString, Package>) -> Result<()> {
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let path = entry.path();
        let kind = entry.file_type()?;
        let (id, package) = if kind.is_file() && path.extension() == Some(OsStr::new("so")) {
            (
                path.file_stem().unwrap().to_owned(),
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
            if m.enabled == Some(false) {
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
        ensure!(
            pending.insert(id.clone(), package).is_none(),
            "duplicate mod {id:?}"
        );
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
            assert_eq!(libraries(root.path()).unwrap(), std::slice::from_ref(&outside));
        }
    }
}
