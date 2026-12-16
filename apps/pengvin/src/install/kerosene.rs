//! Kerosene (`mods/kerosene`) in the default mods folder: built and put there once a player
//! switches it on (see `mod_builds`), and in the state the player left it on an update.
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use tempfile::NamedTempFile;

const LIBRARY: &str = "Kerosene.so";
pub const SWITCHED_OFF: &str = "Kerosene.so.disabled";

/// Whether Kerosene is in `mods` and switched on.
pub fn switched_on(mods: &Path) -> bool {
    mods.join(LIBRARY).symlink_metadata().is_ok()
}

/// Removes a switched-off Kerosene's library from `mods`, and leaves its data: an update calls it
/// when the library was built from older source, so the Mods page offers a new build.
pub fn remove_switched_off(mods: &Path) -> Result<()> {
    let library = mods.join(SWITCHED_OFF);
    match fs::remove_file(&library) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error).with_context(|| library.display().to_string()),
        _ => Ok(()),
    }
}

/// Whether Kerosene is in `mods`, switched on or off.
pub fn present(mods: &Path) -> bool {
    [LIBRARY, SWITCHED_OFF].iter().any(|name| mods.join(name).symlink_metadata().is_ok())
}

/// Writes the files Kerosene ships, those in the folders of `data`, into `mods/.pengvin/data/Kerosene/`, then the library over
/// `Kerosene.so` or `Kerosene.so.disabled`, whichever is there, or as `Kerosene.so.disabled`.
/// Files Kerosene writes itself are not among the ones it ships, so they are never touched.
/// Returns the library files written.
pub fn install(library: &Path, data: [PathBuf; 2], mods: &Path) -> Result<Vec<PathBuf>> {
    ensure!(fs::metadata(library).with_context(|| library.display().to_string())?.is_file(), "{} is not a file", library.display());
    for data in &data {
        ensure!(fs::metadata(data).with_context(|| data.display().to_string())?.is_dir(), "{} is not a folder", data.display());
    }
    let own = mods.join(".pengvin/data/Kerosene");
    fs::create_dir_all(&own).with_context(|| own.display().to_string())?;
    // The host refuses a data folder reached through a link; so does this.
    for folder in [mods.join(".pengvin"), mods.join(".pengvin/data"), own.clone()] {
        ensure!(folder.symlink_metadata()?.is_dir(), "{} is not a folder", folder.display());
    }
    for data in &data {
        for entry in walkdir::WalkDir::new(data).min_depth(1).sort_by_file_name() {
            let entry = entry?;
            let to = own.join(entry.path().strip_prefix(data)?);
            if entry.file_type().is_dir() {
                fs::create_dir_all(&to).with_context(|| to.display().to_string())?;
            } else if entry.file_type().is_file() {
                put(entry.path(), &to)?;
            }
        }
    }
    let mut targets: Vec<PathBuf> = [LIBRARY, SWITCHED_OFF]
        .into_iter()
        .map(|name| mods.join(name))
        .filter(|path| path.symlink_metadata().is_ok())
        .collect();
    if targets.is_empty() {
        targets.push(mods.join(SWITCHED_OFF));
    }
    for target in &targets {
        put(library, target)?;
    }
    Ok(targets)
}

/// Replaces `to` with a copy of `from` by renaming a finished copy over it, so the title or
/// Kerosene never reads half a file. An identical file is left alone.
fn put(from: &Path, to: &Path) -> Result<()> {
    let bytes = fs::read(from).with_context(|| from.display().to_string())?;
    match fs::read(to) {
        Ok(old) if old == bytes => return Ok(()),
        Ok(_) => {}
        Err(error) if matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::IsADirectory) => {}
        Err(error) => return Err(error).with_context(|| to.display().to_string()),
    }
    let folder = to.parent().context("a file without a folder")?;
    let mut copy = NamedTempFile::new_in(folder).with_context(|| folder.display().to_string())?;
    io::Write::write_all(&mut copy, &bytes)?;
    copy.as_file().set_permissions(fs::metadata(from)?.permissions())?;
    copy.persist(to).with_context(|| to.display().to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn read(path: &Path) -> Option<String> {
        fs::read_to_string(path).ok()
    }

    fn names(folder: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(folder).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        names
    }

    #[test]
    fn an_update_keeps_the_switch_and_kerosenes_own_files_and_replaces_what_it_ships() {
        // (library files before, library files after)
        let cases: [(&[&str], &[&str]); 4] = [
            (&[], &[SWITCHED_OFF]),
            (&[LIBRARY], &[LIBRARY]),
            (&[SWITCHED_OFF], &[SWITCHED_OFF]),
            (&[LIBRARY, SWITCHED_OFF], &[LIBRARY, SWITCHED_OFF]),
        ];
        let build = tempfile::tempdir().unwrap();
        let library = build.path().join("libkerosene.so");
        let data = ["upstream", "ours"].map(|name| build.path().join(name));
        write(&library, "new library");
        write(&data[0].join("vehicles.txt"), "new list");
        write(&data[0].join("locales/en-US.ini"), "new words");
        write(&data[1].join("README.md"), "new page");
        for (before, after) in cases {
            let mods = tempfile::tempdir().unwrap();
            let mods = mods.path();
            for name in before {
                write(&mods.join(name), "old library");
            }
            let own = mods.join(".pengvin/data/Kerosene");
            write(&own.join("vehicles.txt"), "old list");
            write(&own.join("settings.ini"), "language=fr-FR\r\n");
            write(&own.join("backup/settings.ini"), "menu_key=F5");

            let written = install(&library, data.clone(), mods).unwrap();

            let want: Vec<PathBuf> = after.iter().map(|name| mods.join(name)).collect();
            assert_eq!(written, want, "{before:?}");
            for path in &want {
                assert_eq!(read(path).as_deref(), Some("new library"), "{before:?}: {}", path.display());
            }
            let mut listed = vec![".pengvin".to_owned()];
            listed.extend(after.iter().map(|name| name.to_string()));
            assert_eq!(names(mods), listed, "{before:?}: the library files and nothing else");
            let files = [
                ("vehicles.txt", "new list"),
                ("locales/en-US.ini", "new words"),
                ("README.md", "new page"),
                ("settings.ini", "language=fr-FR\r\n"),
                ("backup/settings.ini", "menu_key=F5"),
            ];
            for (file, text) in files {
                assert_eq!(read(&own.join(file)).as_deref(), Some(text), "{before:?}: {file}");
            }
            assert_eq!(names(&own), ["README.md", "backup", "locales", "settings.ini", "vehicles.txt"], "{before:?}");
        }
    }
}
