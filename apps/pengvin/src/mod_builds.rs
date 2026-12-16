//! The mods PengVIn builds only once a player wants them: Cheat Menu, Villain Wear and Kerosene.
//! Neither the installer nor a preview builds them up front. Switching one on in the launcher builds
//! it, and an update builds again only the ones switched on whose source changed.
//!
//! An installed PengVIn keeps each build under `<data home>/mod-builds/<id>/<key>/`, where the key
//! names the source the build came from (the trees of `mods/<id>` and of the crates and files it is
//! built with), so a build carries over to every later release that leaves that source alone.
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail, ensure};
use pengvin_core::paths;

pub struct Spec {
    /// The folder under `mods/`, and the loader's id for a built-in.
    pub id: &'static str,
    pub name: &'static str,
    /// Cargo's name for it.
    pub package: &'static str,
    /// The library cargo writes, for a mod that is not a built-in: a built-in's is in
    /// `builtin_mods`, where the loader looks for it.
    library: Option<&'static str>,
    /// A built-in goes into the install's own `mods/<id>/`; Kerosene goes into the mods folder.
    pub built_in: bool,
    /// Its build compiles C++ too.
    cxx: bool,
}

impl Spec {
    /// The library cargo writes.
    pub fn built(&self) -> &'static str {
        self.library
            .or_else(|| crate::builtin_mods::library(self.id))
            .unwrap_or_default()
    }
}

pub const KEROSENE: &str = "kerosene";

pub static SPECS: [Spec; 3] = [
    Spec {
        id: "cheat-menu",
        name: "Cheat Menu",
        package: "cheat-menu",
        library: None,
        built_in: true,
        cxx: false,
    },
    Spec {
        id: "villain-wear",
        name: "Villain Wear",
        package: "villain-wear",
        library: None,
        built_in: true,
        cxx: false,
    },
    Spec {
        id: KEROSENE,
        name: "Kerosene",
        package: "kerosene",
        library: Some("libkerosene.so"),
        built_in: false,
        cxx: true,
    },
];

/// Files a built-in keeps beside its library.
pub const EXTRAS: [&str; 2] = ["mod.toml", "release-render.txt"];

/// The files and trees of the checkout every one of these mods is built with, besides its own folder.
/// Cheat Menu takes its font from `pengvin-vk`.
const SHARED: [&str; 6] = [
    "crates/pengvin-mod",
    "crates/pengvin-vk/src/hud/font.bin",
    "Cargo.lock",
    "Cargo.toml",
    "rust-toolchain.toml",
    ".cargo",
];

pub fn spec(id: &str) -> Option<&'static Spec> {
    SPECS.iter().find(|spec| spec.id == id)
}

/// Where a mod is built from.
pub struct Source {
    /// The checkout, with `mods/<id>` in it.
    pub root: PathBuf,
    /// Cargo's target folder.
    target: PathBuf,
    /// The folder of `target` the profile writes to: `release`, `debug`, `quick`.
    profile: String,
    /// Where an installed PengVIn keeps its builds, one folder per mod. A development checkout
    /// keeps none: it leaves them in its own target folder, beside the `pengvin` it built.
    store: Option<PathBuf>,
}

impl Source {
    /// The installer's: the checkout it built `pengvin` from (`<data home>/build`), with its target folder.
    pub fn installer(root: PathBuf) -> Self {
        Self {
            root,
            target: paths::data_home().join("target"),
            profile: "release".to_owned(),
            store: Some(paths::data_home().join("mod-builds")),
        }
    }

    /// The source this program's mods can be built from: the installer's checkout, while this
    /// program runs installed and that checkout holds its build, or the checkout a development
    /// build runs from (`<root>/target/<profile>/pengvin`). A preview has none.
    pub fn of_running() -> Result<Self> {
        let exe = std::env::current_exe()
            .and_then(fs::canonicalize)
            .context("this program's own file")?;
        let dir = exe.parent().context("this program's folder")?;
        if fs::canonicalize(crate::install::versions()).is_ok_and(|versions| Some(versions.as_path()) == dir.parent()) {
            let root = paths::data_home().join("build");
            let head = git(&root, &["rev-parse", "HEAD"])
                .map_err(|_| anyhow::anyhow!("PengVIn's source checkout is missing. Update PengVIn, then try again."))?;
            ensure!(
                head.trim() == crate::revision::COMMIT,
                "PengVIn's source checkout holds another build. Update PengVIn, then try again."
            );
            return Ok(Self::installer(root));
        }
        if let Some(target) = dir.parent()
            && let Some(root) = target.parent()
            && root.join("Cargo.toml").is_file()
            && root.join("mods").is_dir()
            && let Some(profile) = dir.file_name().and_then(|name| name.to_str())
        {
            return Ok(Self {
                root: root.to_path_buf(),
                target: target.to_path_buf(),
                profile: profile.to_owned(),
                store: None,
            });
        }
        bail!("This PengVIn has no source checkout to build mods from.")
    }

    /// Whether the checkout has `spec`'s crate.
    pub fn has(&self, spec: &Spec) -> bool {
        self.folder(spec).join("Cargo.toml").is_file()
    }

    /// Whether switching `spec` on builds it from here. Kerosene goes into the mods folder an
    /// installed PengVIn loads, so only an installed one builds it, never a development build.
    pub fn builds(&self, spec: &Spec) -> bool {
        self.has(spec) && (spec.built_in || self.store.is_some())
    }

    fn folder(&self, spec: &Spec) -> PathBuf {
        self.root.join("mods").join(spec.id)
    }

    /// The folder cargo writes the library to.
    fn out(&self) -> PathBuf {
        self.target.join(&self.profile)
    }

    /// Builds `spec` with cargo and returns its library. `log` takes cargo's output; without one,
    /// cargo writes to this program's.
    fn cargo(&self, spec: &Spec, log: Option<&Path>) -> Result<PathBuf> {
        ensure!(self.has(spec), "{} is not in this build's source", spec.name);
        let path = search_path();
        if spec.cxx {
            let cxx = std::env::var("CXX").ok();
            let cxx = cxx.as_deref().and_then(|cxx| cxx.split_whitespace().next()).unwrap_or("c++");
            ensure!(
                on_path(cxx, &path),
                "{} needs a C++ compiler: install GCC's (g++), then try again.",
                spec.name
            );
        }
        ensure!(on_path("cargo", &path), "Building {} needs Rust: install Rustup (https://rustup.rs), then try again.", spec.name);
        // Cargo names the dev profile's folder `debug`.
        let profile = if self.profile == "debug" { "dev" } else { self.profile.as_str() };
        let mut cargo = Command::new("cargo");
        cargo
            .current_dir(&self.root)
            .env("PATH", &path)
            .args(["build", "--locked", "--profile", profile, "-p", spec.package])
            .arg("--target-dir")
            .arg(&self.target)
            .stdin(Stdio::null());
        if let Some(log) = log {
            let file = File::create(log).with_context(|| log.display().to_string())?;
            cargo.stdout(file.try_clone()?).stderr(file);
        }
        let status = cargo.status().context("cargo")?;
        if !status.success() {
            let why = log.and_then(last_error).unwrap_or_else(|| format!("cargo {status}"));
            match log {
                Some(log) => bail!("{} did not build: {why}. The build log is {}.", spec.name, log.display()),
                None => bail!("{} did not build: {why}", spec.name),
            }
        }
        let library = self.out().join(spec.built());
        ensure!(library.is_file(), "cargo built no {}", library.display());
        Ok(library)
    }

    /// Names the source a build of `spec` comes from: the git objects of its folder and of
    /// [`SHARED`] at the checkout's HEAD, and the CPU it is built for, since `.cargo` builds for
    /// the host's.
    fn key(&self, spec: &Spec) -> Result<String> {
        let folder = format!("mods/{}", spec.id);
        let mut args = vec!["ls-tree", "HEAD", "--", folder.as_str()];
        args.extend(SHARED);
        let listed = git(&self.root, &args)?;
        ensure!(listed.contains(&folder), "{} is not in this build's source", spec.name);
        let cpu = cpu(&fs::read_to_string("/proc/cpuinfo").unwrap_or_default());
        Ok(crate::setup::tool::sha1(&[spec.id.as_bytes(), b"\0", listed.as_bytes(), b"\0", cpu.as_bytes()]))
    }

    /// Keeps `library`, with a built-in's [`EXTRAS`] from the checkout, in `store` as the build of
    /// `spec` for `key`, in place of any other, and returns the folder that holds it.
    fn keep(&self, store: &Path, spec: &Spec, key: &str, library: &Path) -> Result<PathBuf> {
        let folder = store.join(spec.id);
        let partial = folder.join(format!(".{key}.partial"));
        let _ = fs::remove_dir_all(&partial);
        fs::create_dir_all(&partial).with_context(|| partial.display().to_string())?;
        fs::copy(library, partial.join(spec.built())).with_context(|| library.display().to_string())?;
        for extra in EXTRAS {
            let from = self.folder(spec).join(extra);
            if from.is_file() {
                fs::copy(&from, partial.join(extra)).with_context(|| from.display().to_string())?;
            }
        }
        let kept = folder.join(key);
        let _ = fs::remove_dir_all(&kept);
        fs::rename(&partial, &kept).with_context(|| kept.display().to_string())?;
        prune(store, spec, key);
        Ok(kept)
    }

    /// The folder holding `spec`'s library (and a built-in's extras): the kept build for this
    /// source when there is one, else a new build. `log` takes cargo's output.
    fn build(&self, spec: &Spec, log: Option<&Path>) -> Result<PathBuf> {
        let Some(store) = &self.store else {
            self.cargo(spec, log)?;
            return Ok(self.out());
        };
        let key = self.key(spec)?;
        if let Some(kept) = kept(store, spec, &key) {
            return Ok(kept);
        }
        let library = self.cargo(spec, log)?;
        self.keep(store, spec, &key, &library)
    }

    /// Kerosene's data, which goes with its library into the mods folder.
    fn kerosene_data(&self) -> [PathBuf; 2] {
        let folder = self.root.join("mods").join(KEROSENE);
        [folder.join("upstream/data"), folder.join("data")]
    }
}

/// The build of `spec` kept in `store` for `key`, when there is one.
fn kept(store: &Path, spec: &Spec, key: &str) -> Option<PathBuf> {
    let folder = store.join(spec.id).join(key);
    folder.join(spec.built()).is_file().then_some(folder)
}

/// Removes every build of `spec` kept in `store` but the one for `key`.
fn prune(store: &Path, spec: &Spec, key: &str) {
    for entry in fs::read_dir(store.join(spec.id)).into_iter().flatten().flatten() {
        if entry.file_name() != key {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

/// Puts a built-in's build (the folder holding its library and extras) into the install folder
/// `install`, at `mods/<id>/`, where the loader finds it beside `pengvin`.
fn place_built_in(spec: &Spec, from: &Path, install: &Path) -> Result<()> {
    let dest = install.join("mods").join(spec.id);
    fs::create_dir_all(&dest).with_context(|| dest.display().to_string())?;
    copy_over(&from.join(spec.built()), &dest.join(spec.built()))?;
    for extra in EXTRAS {
        let extra_from = from.join(extra);
        if extra_from.is_file() {
            copy_over(&extra_from, &dest.join(extra))?;
        }
    }
    Ok(())
}

/// Puts `spec`'s build where this program's loader finds it: a built-in into the install folder
/// `install`, Kerosene into the mods folder `mods`, in the state the player left it.
fn place(source: &Source, spec: &Spec, from: &Path, install: &Path, mods: &Path) -> Result<()> {
    if spec.built_in {
        place_built_in(spec, from, install)
    } else {
        crate::install::kerosene::install(&from.join(spec.built()), source.kerosene_data(), mods).map(drop)
    }
}

/// Replaces `to` with a copy of `from` by renaming a finished copy over it, so the loader never
/// reads half a file.
fn copy_over(from: &Path, to: &Path) -> Result<()> {
    if let (Ok(a), Ok(b)) = (fs::canonicalize(from), fs::canonicalize(to))
        && a == b
    {
        return Ok(());
    }
    let name = to.file_name().and_then(|name| name.to_str()).unwrap_or("file");
    let partial = to.with_file_name(format!(".{name}.partial"));
    fs::copy(from, &partial).with_context(|| from.display().to_string())?;
    fs::rename(&partial, to).with_context(|| to.display().to_string())?;
    Ok(())
}

/// What `pengvin install` does with these mods, for the install folder `install` built from
/// `source` (the installer's checkout). A mod with a kept build for this source is installed. One
/// without is built first when `on` says it is switched on. One switched off waits until a player
/// switches it on: its builds of other source are removed, and so is a switched-off Kerosene's
/// library, which was built from one of them. `adopt` is the folder where an installer from before
/// on-demand builds left every mod built at this source: those are kept as they are instead of
/// built again. A mod that does not build is reported and left out, and the install stands.
pub fn install(source: &Source, install: &Path, mods: &Path, adopt: Option<&Path>, on: impl Fn(&Spec) -> bool) {
    let Some(store) = &source.store else { return };
    for spec in &SPECS {
        if !source.has(spec) {
            continue;
        }
        let found = (|| -> Result<Option<PathBuf>> {
            let key = source.key(spec)?;
            if let Some(kept) = kept(store, spec, &key) {
                return Ok(Some(kept));
            }
            if let Some(library) = adopt.map(|folder| folder.join(spec.built())).filter(|library| library.is_file()) {
                return source.keep(store, spec, &key, &library).map(Some);
            }
            if !on(spec) {
                prune(store, spec, &key);
                if !spec.built_in {
                    crate::install::kerosene::remove_switched_off(mods)?;
                }
                return Ok(None);
            }
            println!("==> Building {}, which is switched on", spec.name);
            let library = source.cargo(spec, None)?;
            source.keep(store, spec, &key, &library).map(Some)
        })();
        match found.and_then(|found| found.map(|from| place(source, spec, &from, install, mods)).transpose()) {
            Ok(Some(())) => println!("installed {}", spec.name),
            Ok(None) => {}
            Err(why) => eprintln!("pengvin: {} was not installed: {why:#}", spec.name),
        }
    }
}

/// What the Mods page does when a player switches on a mod that is not built: builds `spec` from
/// this program's source and puts it where this program's loader finds it. Kerosene goes into the
/// mods folder `mods`.
pub fn build_for_running(spec: &Spec, mods: &Path) -> Result<()> {
    let source = Source::of_running()?;
    ensure!(source.builds(spec), "This PengVIn does not build {}.", spec.name);
    let _lock = if source.store.is_some() { Some(lock()?) } else { None };
    let logs = paths::cache_home().join("mod-builds");
    fs::create_dir_all(&logs).with_context(|| logs.display().to_string())?;
    let from = source.build(spec, Some(&logs.join(format!("{}.log", spec.id))))?;
    if spec.built_in && source.store.is_none() {
        // A development build finds it beside `pengvin`, where cargo wrote it.
        return Ok(());
    }
    let exe = std::env::current_exe().and_then(fs::canonicalize).context("this program's own file")?;
    let install = exe.parent().context("this program's folder")?;
    place(&source, spec, &from, install, mods)
}

/// Takes the installer's lock, held while the file is open: neither builds into the shared target
/// folder while the other does.
fn lock() -> Result<File> {
    let home = paths::data_home();
    fs::create_dir_all(&home).with_context(|| home.display().to_string())?;
    let path = home.join("update.lock");
    let file = OpenOptions::new().append(true).create(true).open(&path).with_context(|| path.display().to_string())?;
    // SAFETY: the descriptor is open for as long as `file` lives; the lock goes with it.
    let taken = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0;
    ensure!(taken, "An update is running. Try again when it finishes.");
    Ok(file)
}

fn git(root: &Path, args: &[&str]) -> Result<String> {
    let mut git = Command::new("git");
    git.arg("-C").arg(root).args(args);
    crate::setup::tool::output(git).map_err(anyhow::Error::msg)
}

/// PATH with rustup's folder in front, as install.sh has it: a launcher started from the
/// application menu often has a PATH without it.
fn search_path() -> OsString {
    let cargo_home = std::env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .filter(|home| home.is_absolute())
        .unwrap_or_else(|| paths::home().join(".cargo"));
    let mut folders = vec![cargo_home.join("bin")];
    if let Some(path) = std::env::var_os("PATH") {
        folders.extend(std::env::split_paths(&path));
    }
    std::env::join_paths(folders).unwrap_or_default()
}

fn on_path(program: &str, path: &OsString) -> bool {
    if program.contains('/') {
        return Path::new(program).is_file();
    }
    std::env::split_paths(path).any(|folder| folder.join(program).is_file())
}

/// The last line of a cargo log that says what failed.
fn last_error(log: &Path) -> Option<String> {
    let text = fs::read_to_string(log).ok()?;
    text.lines()
        .rev()
        .find(|line| line.starts_with("error"))
        .map(|line| line.trim().to_owned())
}

/// The model and features of the first CPU in `cpuinfo`, which a native build depends on.
fn cpu(cpuinfo: &str) -> String {
    let first = cpuinfo.split("\n\n").next().unwrap_or_default();
    first
        .lines()
        .filter(|line| line.starts_with("model name") || line.starts_with("flags"))
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn write(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn read(path: &Path) -> Option<String> {
        fs::read_to_string(path).ok()
    }

    /// A checkout with the crates of `ids`, committed, as a source whose builds `store` keeps.
    struct Checkout {
        _home: tempfile::TempDir,
        source: Source,
        store: PathBuf,
        install: PathBuf,
        mods: PathBuf,
    }

    impl Checkout {
        fn new(ids: &[&str]) -> Self {
            let home = tempfile::tempdir().unwrap();
            let root = home.path().join("build");
            for id in ids {
                write(&root.join("mods").join(id).join("Cargo.toml"), "[package]\n");
                write(&root.join("mods").join(id).join("mod.toml"), "id\n");
            }
            write(&root.join("Cargo.lock"), "lock\n");
            let checkout = Self {
                store: home.path().join("mod-builds"),
                install: home.path().join("version"),
                mods: home.path().join("mods"),
                source: Source {
                    root,
                    target: home.path().join("target"),
                    profile: "release".to_owned(),
                    store: Some(home.path().join("mod-builds")),
                },
                _home: home,
            };
            checkout.git(&["init", "-q"]);
            checkout.commit();
            checkout
        }

        fn git(&self, args: &[&str]) {
            let status = Command::new("git")
                .arg("-C")
                .arg(&self.source.root)
                .args(["-c", "user.name=test", "-c", "user.email=test@example.invalid", "-c", "commit.gpgsign=false"])
                .args(args)
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?}");
        }

        fn commit(&self) {
            self.git(&["add", "-A"]);
            self.git(&["commit", "-q", "-m", "source"]);
        }

        /// Changes the source of `id`, so its key changes.
        fn change(&self, id: &str) {
            write(&self.source.root.join("mods").join(id).join("src.rs"), "changed\n");
            self.commit();
        }

        fn install(&self, adopt: Option<&Path>, on: impl Fn(&Spec) -> bool) {
            install(&self.source, &self.install, &self.mods, adopt, on);
        }

        /// The kept builds of `id`.
        fn kept(&self, id: &str) -> Vec<PathBuf> {
            fs::read_dir(self.store.join(id))
                .into_iter()
                .flatten()
                .flatten()
                .map(|entry| entry.path())
                .collect()
        }
    }

    #[test]
    fn an_old_installers_build_is_kept_and_installed_then_reused_without_asking() {
        let checkout = Checkout::new(&["cheat-menu"]);
        let spec = spec("cheat-menu").unwrap();
        let adopt = checkout._home.path().join("old-target");
        write(&adopt.join(spec.built()), "built by the old installer");

        checkout.install(Some(&adopt), |_| panic!("an adopted build needs no switch"));

        let placed = checkout.install.join("mods/cheat-menu");
        assert_eq!(read(&placed.join(spec.built())).as_deref(), Some("built by the old installer"));
        assert_eq!(read(&placed.join("mod.toml")).as_deref(), Some("id\n"), "with its extras from the checkout");
        let kept = checkout.kept("cheat-menu");
        assert_eq!(kept.len(), 1, "{kept:?}");

        // The next update, at the same source and without the old installer's folder.
        fs::remove_dir_all(&checkout.install).unwrap();
        checkout.install(None, |_| panic!("a kept build needs no switch"));
        assert_eq!(read(&placed.join(spec.built())).as_deref(), Some("built by the old installer"));
        assert_eq!(checkout.kept("cheat-menu"), kept);
    }

    #[test]
    fn a_mod_switched_off_whose_source_changed_is_neither_built_nor_installed_and_its_old_build_goes() {
        let checkout = Checkout::new(&["cheat-menu"]);
        let spec = spec("cheat-menu").unwrap();
        let adopt = checkout._home.path().join("old-target");
        write(&adopt.join(spec.built()), "old");
        checkout.install(Some(&adopt), |_| false);
        fs::remove_dir_all(&checkout.install).unwrap();
        checkout.change("cheat-menu");

        let asked = Cell::new(0);
        checkout.install(None, |spec| {
            assert_eq!(spec.id, "cheat-menu");
            asked.set(asked.get() + 1);
            false
        });

        assert_eq!(asked.get(), 1);
        assert!(!checkout.install.join("mods/cheat-menu").exists(), "installed from other source");
        assert!(checkout.kept("cheat-menu").is_empty(), "{:?}", checkout.kept("cheat-menu"));
    }

    #[test]
    fn a_switched_off_kerosene_built_from_other_source_leaves_the_mods_folder_and_its_data_stays() {
        let checkout = Checkout::new(&[KEROSENE]);
        write(&checkout.mods.join("Kerosene.so.disabled"), "old library");
        write(&checkout.mods.join(".pengvin/data/Kerosene/settings.ini"), "language=fr-FR\n");

        checkout.install(None, |_| false);

        assert!(!checkout.mods.join("Kerosene.so.disabled").exists());
        assert!(!crate::install::kerosene::present(&checkout.mods), "so the Mods page offers a new build");
        assert_eq!(read(&checkout.mods.join(".pengvin/data/Kerosene/settings.ini")).as_deref(), Some("language=fr-FR\n"));
    }

    #[test]
    fn a_mod_the_checkout_lacks_is_left_alone() {
        let checkout = Checkout::new(&["cheat-menu"]);
        write(&checkout.mods.join("Kerosene.so.disabled"), "a library");

        let asked = Cell::new(Vec::new());
        checkout.install(None, |spec| {
            let mut ids = asked.take();
            ids.push(spec.id);
            asked.set(ids);
            false
        });

        assert_eq!(asked.take(), ["cheat-menu"], "only the mod the checkout has");
        assert!(checkout.mods.join("Kerosene.so.disabled").exists());
    }

    #[test]
    fn a_built_in_goes_into_the_install_with_its_extras() {
        let tmp = tempfile::tempdir().unwrap();
        let from = tmp.path().join("kept");
        let spec = spec("villain-wear").unwrap();
        write(&from.join(spec.built()), "elf");
        write(&from.join("mod.toml"), "library = 'libvillain_wear.so'\n");
        let install = tmp.path().join("version");
        write(&install.join("mods/villain-wear").join(spec.built()), "old elf");

        place_built_in(spec, &from, &install).unwrap();

        let placed = install.join("mods/villain-wear");
        assert_eq!(fs::read_to_string(placed.join(spec.built())).unwrap(), "elf");
        assert!(placed.join("mod.toml").is_file());
        assert!(!placed.join("release-render.txt").exists(), "an extra the build lacks");
    }

    #[test]
    fn every_mod_names_the_library_its_build_writes() {
        let built: Vec<_> = SPECS.iter().map(Spec::built).collect();
        assert_eq!(built, ["libcheat_menu.so", "libvillain_wear.so", "libkerosene.so"]);
    }

    #[test]
    fn only_an_installed_pengvin_builds_kerosene_into_the_mods_folder() {
        let mut checkout = Checkout::new(&["cheat-menu", KEROSENE]);
        let kerosene = spec(KEROSENE).unwrap();
        let cheat_menu = spec("cheat-menu").unwrap();
        assert!(checkout.source.builds(kerosene));
        checkout.source.store = None;
        assert!(!checkout.source.builds(kerosene));
        assert!(checkout.source.builds(cheat_menu));
        assert!(!checkout.source.builds(spec("villain-wear").unwrap()));
    }

    #[test]
    fn cheat_menus_font_from_pengvin_vk_is_part_of_its_source() {
        let checkout = Checkout::new(&["cheat-menu"]);
        let spec = spec("cheat-menu").unwrap();
        let font = checkout.source.root.join("crates/pengvin-vk/src/hud/font.bin");
        write(&font, "font\n");
        checkout.commit();
        let before = checkout.source.key(spec).unwrap();
        write(&font, "another font\n");
        checkout.commit();
        assert_ne!(checkout.source.key(spec).unwrap(), before);
    }

    #[test]
    fn a_build_is_for_the_cpu_model_and_features_of_this_machine() {
        let info = "processor\t: 0\nmodel name\t: Ryzen\nflags\t\t: avx2\ncpu MHz\t\t: 3000\n\nprocessor\t: 1\nmodel name\t: Ryzen\nflags\t\t: avx2\ncpu MHz\t\t: 4000\n";
        assert_eq!(cpu(info), "model name\t: Ryzen\nflags\t\t: avx2");
        assert_ne!(cpu(info), cpu(&info.replace("avx2", "avx512f")));
    }

    #[test]
    fn only_a_failing_line_explains_a_failed_build() {
        let tmp = tempfile::tempdir().unwrap();
        let log = tmp.path().join("build.log");
        write(&log, "   Compiling cheat-menu\nerror[E0425]: cannot find value `x`\n  --> src/lib.rs:1:1\nerror: could not compile `cheat-menu`\n");
        assert_eq!(last_error(&log).as_deref(), Some("error: could not compile `cheat-menu`"));
        write(&log, "   Compiling cheat-menu\n");
        assert_eq!(last_error(&log), None);
    }

    #[test]
    fn a_program_is_found_on_the_path_or_by_its_own_path() {
        let tmp = tempfile::tempdir().unwrap();
        write(&tmp.path().join("bin/cargo"), "");
        let path = std::env::join_paths([tmp.path().join("none"), tmp.path().join("bin")]).unwrap();
        assert!(on_path("cargo", &path));
        assert!(!on_path("c++", &path));
        assert!(on_path(tmp.path().join("bin/cargo").to_str().unwrap(), &OsString::new()));
    }
}
