//! The files table (ABI v1.8): mods' files shown in the title's folder by
//! [`pengvin_win32::file_overlay`].

use std::path::{Path, PathBuf};

use pengvin_mod::files::FilesApi;
use pengvin_win32::file_overlay::{self, Layer};

use super::callbacks::{Callbacks, HookKind};
use super::{ModContext, Utf8, mod_ctx, own_path};

/// The longest path the title can name.
const MAX_PATH_BYTES: usize = 32_767;

pub(super) fn api(ctx: usize) -> FilesApi {
    FilesApi { ctx, overlay, remove }
}

unsafe extern "C" fn overlay(ctx: usize, path: Utf8, source: Utf8) -> u64 {
    // SAFETY: `ctx` is the pinned `ModContext` this table was built for.
    let Some(c) = (unsafe { mod_ctx(ctx) }) else {
        return 0;
    };
    // SAFETY: the mod lends both texts for the call.
    let texts = unsafe { (path.text(MAX_PATH_BYTES), source.text(MAX_PATH_BYTES)) };
    let (Some(path), Some(source)) = texts else {
        let mod_id = &c.identity.id;
        tracing::warn!(%mod_id, "mods: a mod's files are not shown in the title's folder: invalid or overlong UTF-8 path/source");
        return 0;
    };
    let mod_id = &c.identity.id;
    match show(c, path, source) {
        Ok((handle, files)) => {
            tracing::info!(%mod_id, path, source, files, "mods: a mod shows its files in the title's folder");
            handle
        }
        Err(why) => {
            tracing::warn!(%mod_id, path, source, %why, "mods: a mod's files are not shown in the title's folder");
            0
        }
    }
}

/// `raw` as [`own_path`] finds it, refused if it is a link or is reached through one inside the
/// mod's folders. The folders themselves may be links.
fn own_source(mod_dir: &Path, data_dir: &Path, raw: &str) -> Result<PathBuf, String> {
    let source = own_path(mod_dir, data_dir, raw)
        .ok_or("the source is not in the mod's folder or its data folder")?;
    let roots = [mod_dir, data_dir];
    // Rebuilt from its names: a trailing `/` would have a link followed.
    let named: PathBuf = mod_dir.join(raw.replace('\\', "/")).components().collect();
    for path in named.ancestors() {
        if roots.contains(&path) {
            break;
        }
        if path.symlink_metadata().is_ok_and(|meta| meta.is_symlink()) {
            return Err(format!("{} is a link", path.display()));
        }
        // The folder by another name, as a mod that follows links itself would give it.
        if path.canonicalize().is_ok_and(|path| roots.iter().any(|root| root.canonicalize().is_ok_and(|root| root == path))) {
            break;
        }
    }
    Ok(source)
}

fn show(c: &ModContext, path: &str, source: &str) -> Result<(u64, usize), String> {
    if c.title_dir.is_empty() {
        return Err("the title's folder is not known".into());
    }
    let source = own_source(Path::new(&c.mod_dir), Path::new(&c.data_dir), source)?;
    let layer = Layer::read(Path::new(&c.title_dir), path, &source)?;
    let files = layer.files();
    let mut shown = Err("the mod has ended".into());
    c.calls.register(HookKind::Overlay, || {
        shown = file_overlay::add(layer, &c.identity.id);
        *shown.as_ref().unwrap_or(&0)
    });
    shown.map(|handle| (handle, files))
}

unsafe extern "C" fn remove(ctx: usize, handle: u64) -> bool {
    // SAFETY: as in `overlay`.
    unsafe { mod_ctx(ctx) }
        .is_some_and(|c| c.calls.remove(HookKind::Overlay, handle) && file_overlay::remove(handle))
}

/// Takes away all that one mod shows, for good.
pub(super) fn close_owner(calls: &Callbacks) {
    for handle in calls.close(HookKind::Overlay) {
        file_overlay::remove(handle);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use pengvin_mod::{Host, HostApi, ModCallbacks};
    use pengvin_win32::fs::{ResolveMode, resolve_path};

    use super::*;
    use crate::mods::tests::discovered;
    use crate::mods::{Entry, HostServices, InitEnv, Loaded, input};

    unsafe extern "C" fn accept(_: *const HostApi, _: *mut ModCallbacks) -> bool {
        true
    }

    /// A title's folder and a mods folder, with one mod's `a.rpf` and `tree/new.rpf`.
    fn folders() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let (title, mods) = (dir.path().join("title"), dir.path().join("mods"));
        std::fs::create_dir_all(&title).unwrap();
        std::fs::create_dir_all(mods.join("one/tree")).unwrap();
        std::fs::create_dir_all(mods.join("two")).unwrap();
        for file in [title.join("common.rpf"), mods.join("one/a.rpf"), mods.join("one/tree/new.rpf"), mods.join("two/a.rpf")] {
            std::fs::write(file, b"x").unwrap();
        }
        (dir, title, mods)
    }

    fn env<'a>(title: &Path, mods: &'a Path) -> InitEnv<'a> {
        let mut env = InitEnv::new(mods, 0x10000, 0x1000, 0, HostServices::noop(), input::InputState::new());
        env.set_title_dir(title);
        env
    }

    fn host(loaded: &Loaded) -> Host {
        // SAFETY: the table is pinned in `loaded`, which the tests keep.
        unsafe { Host::from_raw(&*loaded._host_api.0) }.unwrap()
    }

    /// The host file the title gets for `name`.
    fn opens(title: &Path, name: &str) -> Option<PathBuf> {
        resolve_path(title.join(name).to_str().unwrap(), ResolveMode::Existing).ok()
    }

    #[test]
    fn a_mod_shows_only_files_of_its_own_and_removes_only_its_own_overlays() {
        let (_dir, title, mods) = folders();
        let mut env = env(&title, &mods);
        let mut load = |id: &str| env.init(&discovered(id, &mods.join(id)), Entry::Native(accept)).unwrap();
        let (one, two) = (load("one"), load("two"));
        let (files_one, files_two) = (host(&one), host(&two));
        let (files_one, files_two) = (files_one.files(), files_two.files());

        let data = Path::new(host(&one).data_dir()).join("made.rpf");
        std::fs::write(&data, b"made").unwrap();
        std::os::unix::fs::symlink(mods.join("two/a.rpf"), mods.join("one/link.rpf")).unwrap();
        std::os::unix::fs::symlink("a.rpf", mods.join("one/own_link.rpf")).unwrap();
        for source in ["../two/a.rpf", mods.join("two/a.rpf").to_str().unwrap(), "link.rpf", "own_link.rpf", "absent", "a\0b", "", "/etc/passwd"] {
            assert_eq!(files_one.overlay("common.rpf", source), None, "{source:?}");
        }
        for source in ["a.rpf", "tree/../a.rpf", mods.join("one/a.rpf").to_str().unwrap(), data.to_str().unwrap()] {
            let handle = files_one.overlay("common.rpf", source).expect(source);
            assert!(!files_two.remove(handle), "another mod's");
            assert_eq!(files_two.overlay("Common.RPF", "a.rpf"), None, "shown already");
            assert_ne!(opens(&title, "common.rpf"), Some(title.join("common.rpf")));
            assert!(files_one.remove(handle));
            assert!(!files_one.remove(handle));
            assert_eq!(opens(&title, "common.rpf"), Some(title.join("common.rpf")));
        }
        env.session.shutdown(&[one, two]);
    }

    #[test]
    fn a_source_through_a_link_is_refused_unless_the_link_is_the_mods_folder() {
        use std::os::unix::fs::symlink;
        let (dir, _title, mods) = folders();
        let (real, data, linked) = (mods.join("one"), dir.path().join("data"), dir.path().join("linked"));
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(data.join("made.rpf"), b"x").unwrap();
        symlink(&real, &linked).unwrap();
        symlink("a.rpf", real.join("file")).unwrap();
        symlink("tree", real.join("folder")).unwrap();
        symlink(".", real.join("itself")).unwrap();
        symlink(data.join("made.rpf"), real.join("into_data")).unwrap();
        symlink("made.rpf", data.join("file")).unwrap();

        for mod_dir in [&real, &linked] {
            let source = |raw: &str| own_source(mod_dir, &data, raw);
            let in_data = data.join("file");
            for raw in ["file", "folder", "folder/", "folder/.", "folder\\new.rpf", "itself/a.rpf", "into_data", in_data.to_str().unwrap()] {
                assert!(source(raw).is_err(), "{raw:?} in {mod_dir:?}");
            }
            let (absolute, made) = (real.join("a.rpf"), data.join("made.rpf"));
            for (raw, want) in [
                ("a.rpf", &absolute),
                ("tree/../a.rpf", &absolute),
                ("tree/", &real.join("tree")),
                (absolute.to_str().unwrap(), &absolute),
                (made.to_str().unwrap(), &made),
            ] {
                assert_eq!(source(raw), Ok(want.canonicalize().unwrap()), "{raw:?} in {mod_dir:?}");
            }
        }
    }

    #[test]
    fn a_mods_overlays_end_with_it_and_with_a_refused_entry() {
        static AT_ENTRY: Mutex<Option<u64>> = Mutex::new(None);
        unsafe extern "C" fn refuse(host: *const HostApi, _: *mut ModCallbacks) -> bool {
            // SAFETY: the host's own table.
            let host = unsafe { Host::from_raw(host) }.unwrap();
            *AT_ENTRY.lock().unwrap() = host.files().overlay("", "tree");
            false
        }
        let (_dir, title, mods) = folders();
        let mut env = env(&title, &mods);
        let one = discovered("one", &mods.join("one"));
        assert!(env.init(&one, Entry::Native(refuse)).is_err());
        assert!(AT_ENTRY.lock().unwrap().is_some());
        assert_eq!(opens(&title, "new.rpf"), None, "after a refused entry");

        let loaded = env.init(&one, Entry::Native(accept)).unwrap();
        let host = host(&loaded);
        assert!(host.files().overlay("", "tree").is_some());
        assert_eq!(opens(&title, "new.rpf"), Some(mods.join("one/tree/new.rpf").canonicalize().unwrap()));
        env.session.shutdown(&[loaded]);
        assert_eq!(opens(&title, "new.rpf"), None, "after the session");
    }

    #[test]
    fn nothing_is_shown_without_a_title_folder() {
        let (_dir, _title, mods) = folders();
        let mut env = InitEnv::new(&mods, 0x10000, 0x1000, 0, HostServices::noop(), input::InputState::new());
        let loaded = env.init(&discovered("one", &mods.join("one")), Entry::Native(accept)).unwrap();
        assert_eq!(host(&loaded).files().overlay("common.rpf", "a.rpf"), None);
        env.session.shutdown(&[loaded]);
    }
}
