//! The mods PengVIn builds from its source once a player wants them. [`SPECS`] is all PengVIn
//! knows about them: where their source is, what their build depends on, and how each sits in a
//! mods folder. Once built, they are mods like any other.
//!
//! Switching one on in the launcher builds it into the mods folder the Mods page lists, and an
//! update builds again only the ones switched on whose source changed. An installed PengVIn keeps
//! each build under `<data home>/mod-builds/<id>/<key>/`, where the key names the source the build
//! came from (the trees of the mod's folder and of what it is built with), so a build carries over
//! to every later release that leaves that source alone.
mod spotify;

use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail, ensure};
use pengvin_core::paths;

/// How a mod sits in a mods folder.
pub enum Form {
    /// A package folder `<mods>/<id>/` holding the library and `extras` from the mod's source
    /// folder. The loader takes the package's id from the folder's name, so the folder's switch
    /// (`.pengvin/state.toml`) and data (`.pengvin/data/<id>/`) are keyed by it.
    Package { extras: &'static [&'static str] },
    /// Kerosene's own: `Kerosene.so`, switched by its name, with its data (see `install::kerosene`).
    Kerosene,
}

pub struct Spec {
    /// Its folder in a mods folder, which is its id there, and its folder of kept builds.
    pub id: &'static str,
    pub name: &'static str,
    pub author: &'static str,
    pub description: &'static str,
    /// Its icon on the Mods page before it is built (the `icon.svg` a package carries); Kerosene's
    /// banner, which the page cuts to its first letter.
    pub icon: &'static [u8],
    /// Cargo's name for it.
    package: &'static str,
    /// The library in the installed package and kept-build store.
    pub library: &'static str,
    /// The artifact Cargo writes, before installation normalizes its filename.
    artifact: &'static str,
    /// Its source folder in the checkout.
    folder: &'static str,
    /// The other files and folders of the checkout its build depends on.
    depends: &'static [&'static str],
    /// Its build compiles C++ too.
    cxx: bool,
    /// Optional prerequisites for compiling this mod; a kept build does not need them.
    build_check: Option<fn() -> Option<String>>,
    /// Recognizes a package created before this mod used the shared ownership marker.
    /// Called only for an existing directory, with the package folder as its argument.
    legacy_package: Option<fn(&Path) -> bool>,
    pub form: Form,
}

pub const KEROSENE: &str = "kerosene";

pub static SPECS: [Spec; 6] = [
    Spec {
        id: "cheat-menu",
        name: "Cheat Menu",
        author: "PengVIn",
        description: "F11, or Down and Y on a controller, opens player, vehicle, teleport, weather and world options in the title.",
        icon: include_bytes!("../../../mods/cheat-menu/icon.svg"),
        package: "cheat-menu",
        library: "libcheat_menu.so",
        artifact: "libcheat_menu.so",
        folder: "mods/cheat-menu",
        depends: &["crates/pengvin-mod", "Cargo.lock", "Cargo.toml", "rust-toolchain.toml", ".cargo"],
        cxx: false,
        build_check: None,
        legacy_package: None,
        form: Form::Package { extras: &["mod.toml", "icon.svg"] },
    },
    Spec {
        id: "villain-wear",
        name: "Villain Wear",
        author: "Villain",
        description: "Change outfits, hair, face and body, or switch characters.",
        icon: include_bytes!("../../../mods/villain-wear/icon.svg"),
        package: "villain-wear",
        library: "libvillain_wear.so",
        artifact: "libvillain_wear.so",
        folder: "mods/villain-wear",
        depends: &["crates/pengvin-mod", "Cargo.lock", "Cargo.toml", "rust-toolchain.toml", ".cargo"],
        cxx: false,
        build_check: None,
        legacy_package: None,
        form: Form::Package { extras: &["mod.toml", "icon.svg", "release-render.txt"] },
    },
    Spec {
        id: "spotify-radio",
        name: "Spotify Radio",
        author: "Dot",
        description: "Play Spotify through the title's radio.",
        icon: include_bytes!("../../../mods/spotify-radio/icon.svg"),
        package: "spotify-radio",
        library: "spotify-radio.so",
        artifact: "libspotify_radio.so",
        folder: "mods/spotify-radio",
        depends: &["Cargo.lock", "Cargo.toml", "rust-toolchain.toml", ".cargo"],
        cxx: true,
        build_check: Some(spotify::build_problem),
        legacy_package: Some(spotify::legacy_package),
        form: Form::Package { extras: &["mod.toml", "icon.svg"] },
    },
    Spec {
        id: "wasted-extender",
        name: "Wasted Extender",
        author: "Wasted Extender contributors",
        description: "Holds the title's Wasted death camera/ragdoll, keeps a smoothed rubber-band orbit camera locked to the ragdoll through the title's camera transitions, hides the WASTED title throughout, ramps slow motion from 0.3× to 0.5× and holds it for the 30 s hold, and skips silently with A/Space.",
        icon: include_bytes!("../../../mods/wasted-extender/icon.svg"),
        package: "wasted-extender",
        library: "libwasted_extender.so",
        artifact: "libwasted_extender.so",
        folder: "mods/wasted-extender",
        depends: &["crates/pengvin-mod", "Cargo.lock", "Cargo.toml", "rust-toolchain.toml", ".cargo"],
        cxx: false,
        build_check: None,
        legacy_package: None,
        form: Form::Package { extras: &["mod.toml", "icon.svg"] },
    },
    Spec {
        id: "radio-volume",
        name: "Radio volume",
        author: "PengVIn",
        description: "G, or Y on a controller, in the radio wheel sets the volume of the car radio and the headphones.",
        icon: include_bytes!("../../../mods/radio-volume/icon.svg"),
        package: "radio-volume",
        library: "libradio_volume.so",
        artifact: "libradio_volume.so",
        folder: "mods/radio-volume",
        depends: &["crates/pengvin-mod", "Cargo.lock", "Cargo.toml", "rust-toolchain.toml", ".cargo"],
        cxx: false,
        build_check: None,
        legacy_package: None,
        form: Form::Package { extras: &["mod.toml", "icon.svg"] },
    },
    Spec {
        id: KEROSENE,
        name: "Kerosene",
        author: "ACDevkit",
        description: "A trainer and sandbox menu that F4 opens.",
        icon: include_bytes!("../../../mods/kerosene/upstream/data/banner.png"),
        package: "kerosene",
        library: "libkerosene.so",
        artifact: "libkerosene.so",
        folder: "mods/kerosene",
        depends: &["crates/pengvin-mod", "Cargo.lock", "Cargo.toml", "rust-toolchain.toml", ".cargo"],
        cxx: true,
        build_check: None,
        legacy_package: None,
        form: Form::Kerosene,
    },
];

/// The file in a package folder that marks the package as PengVIn's build of the mod.
const MARK: &str = ".pengvin-build";

pub fn spec(id: &str) -> Option<&'static Spec> {
    SPECS.iter().find(|spec| spec.id == id)
}

impl Spec {
    /// Whether it is in the mods folder `mods`, switched on or off.
    pub fn present(&self, mods: &Path) -> bool {
        match self.form {
            Form::Package { .. } => mods.join(self.id).symlink_metadata().is_ok() || self.loose(mods),
            Form::Kerosene => crate::install::kerosene::present(mods),
        }
    }

    /// Whether its library is loose in `mods`, switched on or off, as a player who built it
    /// themselves leaves it. The loader takes that for another mod, so it would load beside
    /// the package.
    fn loose(&self, mods: &Path) -> bool {
        [self.library, self.artifact].iter().any(|name| {
            [mods.join(name), mods.join(format!("{name}.disabled"))].iter().any(|file| file.symlink_metadata().is_ok())
        })
    }

    /// Whether the mods folder `mods` has it switched on, whether or not it is there.
    pub fn switched_on(&self, mods: &Path) -> bool {
        match self.form {
            Form::Package { .. } => pengvin_runtime::mods::switched_on(mods, self.id),
            Form::Kerosene => crate::install::kerosene::switched_on(mods),
        }
    }

    /// The file a mods folder lists for it once it is there, switched off: what the Mods page
    /// switches on after building it.
    pub fn listed(&self) -> String {
        match self.form {
            Form::Package { .. } => format!("{}/{}", self.id, self.library),
            Form::Kerosene => crate::install::kerosene::SWITCHED_OFF.to_owned(),
        }
    }

    /// Whether `file`, as the mods folder `mods` lists it, is PengVIn's build of it there, which
    /// building it again replaces.
    pub fn built(&self, mods: &Path, file: &str) -> bool {
        let bare = |name: &str| name.strip_suffix(".disabled").unwrap_or(name).to_owned();
        bare(file) == bare(&self.listed()) && self.ours(mods)
    }

    /// Whether its package folder in `mods` is PengVIn's build, so PengVIn may replace or remove
    /// it. An unmarked package is left alone unless the spec recognizes it as an older package
    /// of its own. Without a package, PengVIn may add one unless the mod is there loose.
    fn ours(&self, mods: &Path) -> bool {
        let folder = mods.join(self.id);
        match self.form {
            Form::Package { .. } => match folder.symlink_metadata() {
                Err(why) => why.kind() == io::ErrorKind::NotFound && !self.loose(mods),
                Ok(meta) => meta.is_dir() && (folder.join(MARK).is_file()
                    || self.legacy_package.is_some_and(|owns| owns(&folder))),
            },
            Form::Kerosene => true,
        }
    }

    /// Takes the files it put into `mods` out of it, and leaves its data and its switch.
    fn remove(&self, mods: &Path) -> Result<()> {
        let Form::Package { extras } = self.form else {
            return crate::install::kerosene::remove_switched_off(mods);
        };
        if !self.ours(mods) {
            return Ok(());
        }
        let folder = mods.join(self.id);
        for name in std::iter::once(self.library).chain(extras.iter().copied()) {
            let file = folder.join(name);
            match fs::remove_file(&file) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => {
                    return Err(error).with_context(|| file.display().to_string());
                }
                _ => {}
            }
        }
        // Left there, still marked as PengVIn's, if something else is in it.
        let only_mark = fs::read_dir(&folder).into_iter().flatten().all(|entry| entry.is_ok_and(|entry| entry.file_name() == MARK));
        if only_mark {
            let _ = fs::remove_file(folder.join(MARK));
            let _ = fs::remove_dir(&folder);
        }
        Ok(())
    }
}

/// A build: its library, and the folder that holds a package's extras.
struct Built {
    library: PathBuf,
    extras: PathBuf,
}

impl Built {
    fn kept(spec: &Spec, folder: PathBuf) -> Self {
        Self { library: folder.join(spec.library), extras: folder }
    }
}

/// Where a mod is built from.
pub struct Source {
    /// The checkout.
    pub root: PathBuf,
    /// Cargo's target folder.
    target: PathBuf,
    /// The folder of `target` the profile writes to: `release`, `debug`, `quick`.
    profile: String,
    /// Where an installed PengVIn keeps its builds, one folder per mod. A development checkout
    /// keeps none: it leaves them in its own target folder, beside the `pengvin` it built.
    store: Option<PathBuf>,
}

pub(crate) fn installed_root(dir: &Path) -> PathBuf {
    let root = dir.join("source");
    if root.exists() { root } else { paths::data_home().join("build") }
}

impl Source {
    pub fn installer(root: PathBuf) -> Self {
        Self {
            root,
            target: paths::data_home().join("target"),
            profile: "release".to_owned(),
            store: Some(paths::data_home().join("mod-builds")),
        }
    }

    pub fn verified(root: PathBuf) -> Result<Self> {
        let head = git(&root, &["rev-parse", "HEAD"])
            .map_err(|_| anyhow::anyhow!("PengVIn's source checkout is missing. Update PengVIn, then try again."))?;
        ensure!(head.trim() == crate::revision::COMMIT, "PengVIn's source checkout holds another build. Update PengVIn, then try again.");
        Ok(Self::installer(root))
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
            return Self::verified(installed_root(dir));
        }
        if let Some(target) = dir.parent()
            && let Some(root) = target.parent()
            && root.join("Cargo.toml").is_file()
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

    /// Why switching `spec` on can't build it into the mods folder `mods` from here; `None` when
    /// it can.
    pub fn refuses(&self, spec: &Spec, mods: &Path) -> Option<String> {
        let installed = crate::install::installed().is_some().then(paths::mods);
        self.refuses_beside(spec, mods, installed.as_deref())
            .or_else(|| self.lacks(spec, &compiler(), &search_path()))
    }

    /// What building `spec` here lacks: what its build check names, else the C++ compiler `cxx`
    /// on `path` that it needs. Nothing when a kept build of it needs no building.
    fn lacks(&self, spec: &Spec, cxx: &str, path: &OsString) -> Option<String> {
        if spec.build_check.is_none() && !spec.cxx {
            return None;
        }
        if let Some(store) = &self.store
            && self.key(spec).ok().and_then(|key| kept(store, spec, &key)).is_some()
        {
            return None;
        }
        spec.build_check.and_then(|check| check()).or_else(|| missing_compiler(spec, cxx, path))
    }

    /// [`Self::refuses`], with `installed` the mods folder an installed PengVIn loads, if there is
    /// one. A development build leaves that folder alone: what it builds would load there.
    fn refuses_beside(&self, spec: &Spec, mods: &Path, installed: Option<&Path>) -> Option<String> {
        if !self.has(spec) {
            return Some(format!("This PengVIn's source has no {}.", spec.name));
        }
        let same = |a: &Path, b: &Path| a == b || fs::canonicalize(a).is_ok_and(|a| fs::canonicalize(b).is_ok_and(|b| a == b));
        (self.store.is_none() && installed.is_some_and(|installed| same(mods, installed)))
            .then(|| "To build these mods, pick another Mods folder in Settings: this one belongs to your installed PengVIn.".to_owned())
    }

    fn folder(&self, spec: &Spec) -> PathBuf {
        self.root.join(spec.folder)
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
        if let Some(why) = spec.build_check.and_then(|check| check()) {
            if let Some(log) = log { fs::write(log, &why)?; }
            bail!("{why}");
        }
        if let Some(why) = missing_compiler(spec, &compiler(), &path) {
            bail!(why);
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
        let library = self.out().join(spec.artifact);
        ensure!(library.is_file(), "cargo built no {}", library.display());
        Ok(library)
    }

    /// Names the source a build of `spec` comes from: the git objects of its folder and of what it
    /// depends on at the checkout's HEAD, and the CPU it is built for, since `.cargo` builds for
    /// the host's.
    fn key(&self, spec: &Spec) -> Result<String> {
        let mut args = vec!["ls-tree", "HEAD", "--", spec.folder];
        args.extend(spec.depends);
        let listed = git(&self.root, &args)?;
        ensure!(listed.contains(spec.folder), "{} is not in this build's source", spec.name);
        let cpu = cpu(&fs::read_to_string("/proc/cpuinfo").unwrap_or_default());
        Ok(crate::setup::tool::sha1(&[spec.id.as_bytes(), b"\0", listed.as_bytes(), b"\0", cpu.as_bytes()]))
    }

    /// Keeps `library`, with a package's extras from the checkout, in `store` as the build of
    /// `spec` for `key`, in place of any other.
    fn keep(&self, store: &Path, spec: &Spec, key: &str, library: &Path) -> Result<Built> {
        let folder = store.join(spec.id);
        let partial = folder.join(format!(".{key}.partial"));
        let _ = fs::remove_dir_all(&partial);
        fs::create_dir_all(&partial).with_context(|| partial.display().to_string())?;
        fs::copy(library, partial.join(spec.library)).with_context(|| library.display().to_string())?;
        if let Form::Package { extras } = spec.form {
            for extra in extras {
                let from = self.folder(spec).join(extra);
                if from.is_file() {
                    fs::copy(&from, partial.join(extra)).with_context(|| from.display().to_string())?;
                }
            }
        }
        let kept = folder.join(key);
        let _ = fs::remove_dir_all(&kept);
        fs::rename(&partial, &kept).with_context(|| kept.display().to_string())?;
        prune(store, spec, key);
        Ok(Built::kept(spec, kept))
    }

    /// The build of `spec` for this source: the kept one when there is one, else a new build.
    /// `log` takes cargo's output.
    fn build(&self, spec: &Spec, log: Option<&Path>) -> Result<Built> {
        let Some(store) = &self.store else {
            let library = self.cargo(spec, log)?;
            return Ok(Built { library, extras: self.folder(spec) });
        };
        let key = self.key(spec)?;
        if let Some(kept) = kept(store, spec, &key) {
            return Ok(Built::kept(spec, kept));
        }
        let library = self.cargo(spec, log)?;
        self.keep(store, spec, &key, &library)
    }

    /// Puts `built` into the mods folder `mods`, in the state the player left it.
    fn place(&self, spec: &Spec, built: &Built, mods: &Path) -> Result<()> {
        let Form::Package { extras } = spec.form else {
            let folder = self.folder(spec);
            let data = [folder.join("upstream/data"), folder.join("data")];
            return crate::install::kerosene::install(&built.library, data, mods).map(drop);
        };
        let dest = mods.join(spec.id);
        ensure!(spec.ours(mods), "{} has someone else's {}, so it is left as it is", mods.display(), spec.name);
        fs::create_dir_all(&dest).with_context(|| dest.display().to_string())?;
        let mark = dest.join(MARK);
        fs::write(&mark, "").with_context(|| mark.display().to_string())?;
        copy_over(&built.library, &dest.join(spec.library))?;
        for extra in extras {
            let from = built.extras.join(extra);
            if from.is_file() {
                copy_over(&from, &dest.join(extra))?;
            }
        }
        Ok(())
    }
}

/// The version the source of `spec` in the checkout `root` declares, which its build carries: its
/// `mod.toml`'s, or Kerosene's own (`upstream/src/version.h`).
pub fn declared(root: &Path, spec: &Spec) -> Option<String> {
    let folder = root.join(spec.folder);
    let version = match spec.form {
        Form::Package { .. } => {
            let manifest = fs::read_to_string(folder.join("mod.toml")).ok()?;
            manifest.parse::<toml::Table>().ok()?.get("version")?.as_str()?.to_owned()
        }
        Form::Kerosene => {
            let header = fs::read_to_string(folder.join("upstream/src/version.h")).ok()?;
            header.lines().find_map(|line| {
                let value = line.trim().strip_prefix("#define")?.trim_start().strip_prefix("KEROSENE_VERSION_STRING")?;
                value.trim().strip_prefix('"')?.split('"').next().map(str::to_owned)
            })?
        }
    };
    (!version.is_empty()).then_some(version)
}

/// Whether `latest` is a later version than `installed`: their numbers part by part (`1.10.0`
/// after `1.9.0`), then a release after its pre-releases (`0.13.1` after `0.13.1-alpha`). Neither
/// is later when one doesn't read that way, so nothing offers to update to something older.
pub fn newer(latest: &str, installed: &str) -> bool {
    fn read(version: &str) -> Option<(Vec<u64>, Option<&str>)> {
        let version = version.trim();
        let version = version.strip_prefix('v').unwrap_or(version);
        let version = version.split('+').next()?;
        let (numbers, pre) = match version.split_once('-') {
            Some((numbers, pre)) => (numbers, Some(pre)),
            None => (version, None),
        };
        let numbers = numbers.split('.').map(|part| part.parse().ok()).collect::<Option<Vec<u64>>>()?;
        Some((numbers, pre))
    }
    let (Some((latest, latest_pre)), Some((installed, installed_pre))) = (read(latest), read(installed)) else {
        return false;
    };
    let parts = latest.len().max(installed.len());
    let part = |numbers: &[u64], at: usize| numbers.get(at).copied().unwrap_or(0);
    match (0..parts).map(|at| part(&latest, at).cmp(&part(&installed, at))).find(|order| order.is_ne()) {
        Some(order) => order.is_gt(),
        None => match (latest_pre, installed_pre) {
            (None, Some(_)) => true,
            (Some(latest), Some(installed)) => latest > installed,
            _ => false,
        },
    }
}

/// The folder of the build of `spec` kept in `store` for `key`, when there is one.
fn kept(store: &Path, spec: &Spec, key: &str) -> Option<PathBuf> {
    let folder = store.join(spec.id).join(key);
    folder.join(spec.library).is_file().then_some(folder)
}

/// Removes every build of `spec` kept in `store` but the one for `key`.
fn prune(store: &Path, spec: &Spec, key: &str) {
    for entry in fs::read_dir(store.join(spec.id)).into_iter().flatten().flatten() {
        if entry.file_name() != key {
            let _ = fs::remove_dir_all(entry.path());
        }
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
    let folder = to.parent().context("the destination's folder")?;
    let mut partial = tempfile::NamedTempFile::new_in(folder)?;
    io::copy(&mut File::open(from)?, partial.as_file_mut())?;
    partial.persist(to).with_context(|| to.display().to_string())?;
    Ok(())
}

/// What `pengvin install` does with these mods, built from `source` (the installer's checkout),
/// in each of the mods folders `folders`. Where a mod is switched on, or is there, it gets the
/// build kept for this source; one switched on is built first when none is kept. Where it is
/// switched off and none is kept, its build from other source leaves the folder (its data and
/// switch stay), and the Mods page offers it again. `adopt` is the folder where an installer from
/// before on-demand builds left every mod built at this source: those are kept as they are instead
/// of built again. A package folder PengVIn did not build is left alone. A mod that does not
/// build is reported and left out, and the install stands.
pub fn install(source: &Source, folders: &[PathBuf], adopt: Option<&Path>) {
    let Some(store) = &source.store else { return };
    for spec in &SPECS {
        if !source.has(spec) {
            continue;
        }
        let wanted: Vec<(&Path, bool)> = folders
            .iter()
            .map(|mods| (mods.as_path(), spec.switched_on(mods)))
            .filter(|&(mods, on)| (on || spec.present(mods)) && spec.ours(mods))
            .collect();
        let built = (|| -> Result<Option<Built>> {
            let key = source.key(spec)?;
            if let Some(kept) = kept(store, spec, &key) {
                return Ok(Some(Built::kept(spec, kept)));
            }
            if let Some(library) = adopt.map(|folder| folder.join(spec.artifact)).filter(|library| library.is_file()) {
                return source.keep(store, spec, &key, &library).map(Some);
            }
            if !wanted.iter().any(|&(_, on)| on) {
                prune(store, spec, &key);
                return Ok(None);
            }
            println!("==> Building {}, which is switched on", spec.name);
            let logs = paths::cache_home().join("mod-builds");
            fs::create_dir_all(&logs)?;
            let library = source.cargo(spec, Some(&logs.join(format!("{}.log", spec.id))))?;
            source.keep(store, spec, &key, &library).map(Some)
        })();
        let built = match built {
            Ok(built) => built,
            Err(why) => {
                eprintln!("pengvin: {} was not installed: {why:#}", spec.name);
                continue;
            }
        };
        for (mods, _) in wanted {
            let done = match &built {
                Some(built) => source.place(spec, built, mods).map(|()| println!("installed {} in {}", spec.name, mods.display())),
                None => spec.remove(mods),
            };
            if let Err(why) = done {
                eprintln!("pengvin: {} in {}: {why:#}", spec.name, mods.display());
            }
        }
    }
}

/// What the Mods page does when a player switches on a mod that is not in the mods folder `mods`:
/// builds `spec` from this program's source and puts it there, switched off.
pub fn build_for_running(spec: &Spec, mods: &Path) -> Result<()> {
    let source = Source::of_running()?;
    if let Some(why) = source.refuses(spec, mods) {
        bail!(why);
    }
    let _lock = if source.store.is_some() { Some(lock()?) } else { None };
    let logs = paths::cache_home().join("mod-builds");
    fs::create_dir_all(&logs).with_context(|| logs.display().to_string())?;
    let built = source.build(spec, Some(&logs.join(format!("{}.log", spec.id))))?;
    source.place(spec, &built, mods)
}

/// Takes the installer's lock, held while the file is open: neither builds into the shared target
/// folder while the other does, and nothing removes from it meanwhile.
pub(crate) fn lock() -> Result<File> {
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
pub(crate) fn search_path() -> OsString {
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

/// The C++ compiler a build runs: `CXX`'s program, else `c++`.
fn compiler() -> String {
    std::env::var("CXX").ok().and_then(|cxx| cxx.split_whitespace().next().map(str::to_owned)).unwrap_or_else(|| "c++".to_owned())
}

/// Why `spec` can't be built without the C++ compiler `cxx`, when it needs one and `path` lacks it.
fn missing_compiler(spec: &Spec, cxx: &str, path: &OsString) -> Option<String> {
    (spec.cxx && !on_path(cxx, path)).then(|| format!("{} needs a C++ compiler: install GCC's (g++), then try again.", spec.name))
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
    use pengvin_runtime::mods::save_enabled_override;

    const SPOTIFY: &str = "spotify-radio";

    fn write(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn read(path: &Path) -> Option<String> {
        fs::read_to_string(path).ok()
    }

    /// A checkout with the crates of `ids`, committed, as a source whose builds `store` keeps,
    /// and two mods folders.
    struct Checkout {
        home: tempfile::TempDir,
        source: Source,
        store: PathBuf,
        mods: PathBuf,
        other: PathBuf,
    }

    impl Checkout {
        fn new(ids: &[&str]) -> Self {
            let home = tempfile::tempdir().unwrap();
            let root = home.path().join("build");
            for id in ids {
                let folder = root.join(spec(id).unwrap().folder);
                write(&folder.join("Cargo.toml"), "[package]\n");
                write(&folder.join("mod.toml"), "id\n");
            }
            write(&root.join("Cargo.lock"), "lock\n");
            let checkout = Self {
                store: home.path().join("mod-builds"),
                mods: home.path().join("mods"),
                other: home.path().join("other-mods"),
                source: Source {
                    root,
                    target: home.path().join("target"),
                    profile: "release".to_owned(),
                    store: Some(home.path().join("mod-builds")),
                },
                home,
            };
            checkout.git(&["init", "-q"]);
            checkout.commit();
            checkout
        }

        fn git(&self, args: &[&str]) {
            let status = Command::new("git")
                .arg("-C")
                .arg(&self.source.root)
                // Git commits only with an author, which a machine may not have set.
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
            write(&self.source.root.join(spec(id).unwrap().folder).join("src.rs"), "changed\n");
            self.commit();
        }

        fn install(&self, adopt: Option<&Path>) {
            install(&self.source, &[self.mods.clone(), self.other.clone()], adopt);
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
    fn a_built_in_switched_on_before_this_change_becomes_a_package_in_its_mods_folder_on_the_first_update() {
        let checkout = Checkout::new(&["cheat-menu", "villain-wear"]);
        // As the old installer left them: every mod built beside the program.
        let adopt = checkout.home.path().join("old-target");
        write(&adopt.join("libcheat_menu.so"), "built by the old installer");
        write(&adopt.join("libvillain_wear.so"), "built by the old installer");
        // Cheat Menu was switched on in the second folder only, Villain Wear nowhere.
        save_enabled_override(&checkout.other, "cheat-menu", true).unwrap();
        write(&checkout.other.join(".pengvin/data/cheat-menu/settings.ini"), "kept\n");

        checkout.install(Some(&adopt));

        let package = checkout.other.join("cheat-menu");
        assert_eq!(read(&package.join("libcheat_menu.so")).as_deref(), Some("built by the old installer"));
        assert_eq!(read(&package.join("mod.toml")).as_deref(), Some("id\n"), "with its manifest from the checkout");
        assert_eq!(read(&checkout.other.join(".pengvin/data/cheat-menu/settings.ini")).as_deref(), Some("kept\n"));
        assert!(!checkout.mods.join("cheat-menu").exists(), "switched off there");
        assert!(!checkout.other.join("villain-wear").exists(), "switched on nowhere");
        assert_eq!(checkout.kept("villain-wear").len(), 1, "kept for when it is switched on");

        // The next update, at the same source and without the old installer's folder.
        let kept = checkout.kept("cheat-menu");
        fs::remove_dir_all(&package).unwrap();
        checkout.install(None);
        assert_eq!(read(&package.join("libcheat_menu.so")).as_deref(), Some("built by the old installer"));
        assert_eq!(checkout.kept("cheat-menu"), kept);
    }

    #[test]
    fn a_package_switched_off_whose_source_changed_leaves_the_mods_folder_and_its_data_and_switch_stay() {
        let checkout = Checkout::new(&["villain-wear"]);
        let adopt = checkout.home.path().join("old-target");
        write(&adopt.join("libvillain_wear.so"), "old");
        save_enabled_override(&checkout.mods, "villain-wear", true).unwrap();
        checkout.install(Some(&adopt));
        assert!(checkout.mods.join("villain-wear/libvillain_wear.so").is_file());
        save_enabled_override(&checkout.mods, "villain-wear", false).unwrap();
        write(&checkout.mods.join(".pengvin/data/villain-wear/looks.txt"), "mine\n");
        checkout.change("villain-wear");

        checkout.install(None);

        assert!(!checkout.mods.join("villain-wear").exists(), "built from other source");
        assert!(!spec("villain-wear").unwrap().present(&checkout.mods), "so the Mods page offers a new build");
        assert_eq!(read(&checkout.mods.join(".pengvin/data/villain-wear/looks.txt")).as_deref(), Some("mine\n"));
        assert!(!pengvin_runtime::mods::switched_on(&checkout.mods, "villain-wear"));
        assert!(checkout.kept("villain-wear").is_empty(), "{:?}", checkout.kept("villain-wear"));
    }

    #[test]
    fn a_package_folder_keeps_what_others_put_in_it_when_its_build_leaves() {
        let tmp = tempfile::tempdir().unwrap();
        let spec = spec("villain-wear").unwrap();
        for name in ["libvillain_wear.so", "mod.toml", "release-render.txt", MARK, "notes.txt"] {
            write(&tmp.path().join("villain-wear").join(name), "x");
        }
        spec.remove(tmp.path()).unwrap();
        let mut left: Vec<_> = fs::read_dir(tmp.path().join("villain-wear")).unwrap().map(|e| e.unwrap().file_name()).collect();
        left.sort();
        assert_eq!(left, [MARK, "notes.txt"], "still PengVIn's, so a new build can go there");

        fs::remove_file(tmp.path().join("villain-wear/notes.txt")).unwrap();
        spec.remove(tmp.path()).unwrap();
        assert!(!tmp.path().join("villain-wear").exists());
    }

    #[test]
    fn a_mod_a_player_put_there_loose_gets_no_package_beside_it() {
        let radio = spec(SPOTIFY).unwrap();
        for name in ["spotify-radio.so", "spotify-radio.so.disabled", "libspotify_radio.so", "libspotify_radio.so.disabled"] {
            let checkout = Checkout::new(&[SPOTIFY]);
            let adopt = checkout.home.path().join("old-target");
            write(&adopt.join("libspotify_radio.so"), "PengVIn's build");
            write(&checkout.mods.join(name), "their build");
            save_enabled_override(&checkout.mods, SPOTIFY, true).unwrap();
            save_enabled_override(&checkout.other, SPOTIFY, true).unwrap();
            assert!(radio.present(&checkout.mods), "{name}: offered beside it");

            checkout.install(Some(&adopt));

            assert_eq!(read(&checkout.mods.join(name)).as_deref(), Some("their build"), "{name}");
            assert!(!checkout.mods.join(SPOTIFY).exists(), "{name}: both would load");
            let package = checkout.other.join(SPOTIFY).join("spotify-radio.so");
            assert_eq!(read(&package).as_deref(), Some("PengVIn's build"), "{name}: the other folder");

            // Put beside PengVIn's package later: the package is still PengVIn's to update.
            write(&checkout.other.join(name), "their build");
            fs::remove_file(&package).unwrap();
            checkout.install(None);
            assert_eq!(read(&package).as_deref(), Some("PengVIn's build"), "{name}: not updated");
        }
    }

    #[test]
    fn a_package_pengvin_did_not_build_is_neither_replaced_nor_removed() {
        let checkout = Checkout::new(&["villain-wear"]);
        let adopt = checkout.home.path().join("old-target");
        write(&adopt.join("libvillain_wear.so"), "PengVIn's build");
        // A player's own build, switched on, beside a folder that wants PengVIn's.
        let theirs = checkout.mods.join("villain-wear");
        write(&theirs.join("libvillain_wear.so"), "their build");
        write(&theirs.join("mod.toml"), "theirs\n");
        save_enabled_override(&checkout.mods, "villain-wear", true).unwrap();
        save_enabled_override(&checkout.other, "villain-wear", true).unwrap();

        checkout.install(Some(&adopt));

        assert_eq!(read(&theirs.join("libvillain_wear.so")).as_deref(), Some("their build"));
        assert_eq!(read(&theirs.join("mod.toml")).as_deref(), Some("theirs\n"));
        assert!(!theirs.join(MARK).exists());
        assert_eq!(read(&checkout.other.join("villain-wear/libvillain_wear.so")).as_deref(), Some("PengVIn's build"));
        let source = &checkout.source;
        let built = Built::kept(spec("villain-wear").unwrap(), checkout.kept("villain-wear").remove(0));
        assert!(source.place(spec("villain-wear").unwrap(), &built, &checkout.mods).is_err(), "nor by the Mods page");

        // Switched off, with no build kept for the source it is at now.
        save_enabled_override(&checkout.mods, "villain-wear", false).unwrap();
        save_enabled_override(&checkout.other, "villain-wear", false).unwrap();
        checkout.change("villain-wear");
        checkout.install(None);

        assert_eq!(read(&theirs.join("libvillain_wear.so")).as_deref(), Some("their build"));
        assert_eq!(read(&theirs.join("mod.toml")).as_deref(), Some("theirs\n"));
        assert!(!checkout.other.join("villain-wear").exists(), "PengVIn's own build leaves");
    }

    #[test]
    fn spotify_migrates_and_reuses_builds_with_the_public_filename_and_preserved_switches() {
        let checkout = Checkout::new(&[SPOTIFY]);
        let radio = spec(SPOTIFY).unwrap();
        write(&checkout.source.folder(radio).join("mod.toml"), include_str!("../../../mods/spotify-radio/mod.toml"));
        checkout.commit();
        checkout.install(None);
        assert!(!radio.present(&checkout.mods));
        assert!(!radio.present(&checkout.other));
        assert!(checkout.kept(SPOTIFY).is_empty());

        // A switch left by the old built-in migrates into the chosen folder, initially absent.
        save_enabled_override(&checkout.other, SPOTIFY, true).unwrap();
        let adopt = checkout.home.path().join("old-target");
        write(&adopt.join("libspotify_radio.so"), "current build");
        checkout.install(Some(&adopt));
        let package = checkout.other.join(SPOTIFY);
        assert_eq!(read(&package.join("spotify-radio.so")).as_deref(), Some("current build"));
        assert!(!package.join("libspotify_radio.so").exists());
        assert_eq!(radio.listed(), "spotify-radio/spotify-radio.so");
        assert!(radio.switched_on(&checkout.other));
        assert!(!radio.present(&checkout.mods), "a fresh disabled folder still offers the mod");
        assert!(pengvin_runtime::mods::discover_packages(&checkout.other).all.iter().any(|m| m.id == SPOTIFY && m.enabled && m.library.is_some()));

        // Upgrade our earlier generated package in another folder, retaining its disabled choice.
        let old_package = checkout.mods.join(SPOTIFY);
        write(&old_package.join("mod.toml"), "name = 'Spotify Radio'\nauthor = 'Dot'\nlibrary = 'spotify-radio.so'\nenabled = false\n");
        write(&old_package.join("spotify-radio.so"), "previous build");
        write(&checkout.mods.join(".pengvin/data/spotify-radio/settings.ini"), "keep");
        save_enabled_override(&checkout.mods, SPOTIFY, false).unwrap();
        fs::remove_file(package.join("spotify-radio.so")).unwrap();
        checkout.install(None);
        for root in [&checkout.mods, &checkout.other] {
            assert_eq!(read(&root.join(SPOTIFY).join("spotify-radio.so")).as_deref(), Some("current build"));
            assert!(root.join(SPOTIFY).join(MARK).is_file());
        }
        assert!(!radio.switched_on(&checkout.mods));
        assert!(radio.switched_on(&checkout.other));
        assert!(checkout.source.refuses_beside(radio, &checkout.other, None).is_none());

        save_enabled_override(&checkout.other, SPOTIFY, false).unwrap();
        checkout.change(SPOTIFY);
        checkout.install(None);
        assert!(!radio.present(&checkout.mods));
        assert!(!radio.present(&checkout.other));
        assert_eq!(read(&checkout.mods.join(".pengvin/data/spotify-radio/settings.ini")).as_deref(), Some("keep"));
        assert!(!radio.switched_on(&checkout.mods) && !radio.switched_on(&checkout.other));

        // A player-supplied manifest still overrides Spotify's offered build.
        write(&old_package.join("mod.toml"), "name = 'Personal Radio'\nlibrary = 'custom.so'\n");
        write(&old_package.join("custom.so"), "player's build");
        save_enabled_override(&checkout.mods, SPOTIFY, true).unwrap();
        checkout.install(Some(&adopt));
        radio.remove(&checkout.mods).unwrap();
        assert_eq!(read(&old_package.join("custom.so")).as_deref(), Some("player's build"));
        assert!(!old_package.join(MARK).exists());
    }

    #[test]
    fn spotify_placement_does_not_follow_a_package_symlink_or_a_leftover_partial_file() {
        let checkout = Checkout::new(&[SPOTIFY]);
        let radio = spec(SPOTIFY).unwrap();
        let outside = checkout.home.path().join("outside");
        write(&outside.join("spotify-radio.so"), "player's file");
        write(&outside.join(MARK), "");
        fs::create_dir_all(&checkout.mods).unwrap();
        let dest = checkout.mods.join(SPOTIFY);
        std::os::unix::fs::symlink(&outside, &dest).unwrap();
        let built = Built { library: checkout.home.path().join("build.so"), extras: checkout.source.folder(radio) };
        write(&built.library, "new build");
        assert!(checkout.source.place(radio, &built, &checkout.mods).is_err());
        radio.remove(&checkout.mods).unwrap();
        assert_eq!(read(&outside.join("spotify-radio.so")).as_deref(), Some("player's file"));
        fs::remove_file(&dest).unwrap();
        fs::create_dir_all(&dest).unwrap();
        write(&dest.join(MARK), "");
        std::os::unix::fs::symlink(outside.join("spotify-radio.so"), dest.join(".spotify-radio.so.partial")).unwrap();
        checkout.source.place(radio, &built, &checkout.mods).unwrap();
        assert_eq!(read(&dest.join("spotify-radio.so")).as_deref(), Some("new build"));
        assert_eq!(read(&outside.join("spotify-radio.so")).as_deref(), Some("player's file"));
    }

    #[test]
    fn a_switched_off_kerosene_built_from_other_source_leaves_the_mods_folder_and_its_data_stays() {
        let checkout = Checkout::new(&[KEROSENE]);
        write(&checkout.mods.join("Kerosene.so.disabled"), "old library");
        write(&checkout.mods.join(".pengvin/data/Kerosene/settings.ini"), "language=fr-FR\n");

        checkout.install(None);

        assert!(!checkout.mods.join("Kerosene.so.disabled").exists());
        assert!(!crate::install::kerosene::present(&checkout.mods), "so the Mods page offers a new build");
        assert_eq!(read(&checkout.mods.join(".pengvin/data/Kerosene/settings.ini")).as_deref(), Some("language=fr-FR\n"));
    }

    #[test]
    fn a_mod_the_checkout_lacks_is_left_alone() {
        let checkout = Checkout::new(&["cheat-menu"]);
        write(&checkout.mods.join("Kerosene.so.disabled"), "a library");
        write(&checkout.mods.join("villain-wear/libvillain_wear.so"), "a library");

        checkout.install(None);

        assert!(checkout.mods.join("Kerosene.so.disabled").exists());
        assert!(checkout.mods.join("villain-wear/libvillain_wear.so").exists());
    }

    #[test]
    fn spec_build_checks_report_failures_but_do_not_block_a_kept_build() {
        let checkout = Checkout::new(&["cheat-menu"]);
        let checked = Spec {
            id: "external-mod",
            build_check: Some(|| Some("missing test dependency".to_owned())),
            form: Form::Package { extras: &[] },
            ..SPECS[0]
        };
        let unchecked = Spec {
            build_check: None,
            form: Form::Package { extras: &[] },
            ..checked
        };
        assert!(checkout.source.refuses(&unchecked, &checkout.other).is_none());
        let refused = checkout.source.refuses(&checked, &checkout.other).unwrap();
        let log = checkout.home.path().join("build.log");
        let error = checkout.source.cargo(&checked, Some(&log)).unwrap_err();
        assert_eq!(error.to_string(), refused);
        assert_eq!(read(&log).as_deref(), Some(refused.as_str()));

        let library = checkout.home.path().join("built.so");
        write(&library, "kept build");
        let key = checkout.source.key(&checked).unwrap();
        let kept = checkout.source.keep(&checkout.store, &checked, &key, &library).unwrap();
        assert!(checkout.source.refuses(&checked, &checkout.other).is_none());
        assert_eq!(checkout.source.build(&checked, Some(&log)).unwrap().library, kept.library);
    }

    #[test]
    fn a_mod_with_cpp_cannot_be_built_without_a_compiler_on_the_path_unless_a_kept_build_needs_none() {
        let checkout = Checkout::new(&["cheat-menu"]);
        let cpp = Spec { id: "external-mod", cxx: true, build_check: None, form: Form::Package { extras: &[] }, ..SPECS[0] };
        let rust = Spec { cxx: false, form: Form::Package { extras: &[] }, ..SPECS[0] };
        let bin = checkout.home.path().join("bin");
        write(&bin.join("g++"), "");
        let compiler = bin.join("g++").display().to_string();
        let with = std::env::join_paths([&bin]).unwrap();
        let without = std::env::join_paths([checkout.home.path().join("empty")]).unwrap();
        let cases = [
            ("C++ with its compiler there", &cpp, "g++", &with, true),
            ("C++ with another compiler there", &cpp, "c++", &with, false),
            ("C++ with nothing there", &cpp, "g++", &without, false),
            ("C++ with its compiler named by its path", &cpp, compiler.as_str(), &without, true),
            ("Rust alone", &rust, "c++", &without, true),
        ];
        for (name, spec, cxx, path, builds) in cases {
            assert_eq!(checkout.source.lacks(spec, cxx, path).is_none(), builds, "{name}");
        }

        let library = checkout.home.path().join("built.so");
        write(&library, "kept build");
        let key = checkout.source.key(&cpp).unwrap();
        checkout.source.keep(&checkout.store, &cpp, &key, &library).unwrap();
        assert!(checkout.source.lacks(&cpp, "g++", &without).is_none(), "a kept build needs no compiler");
    }

    #[test]
    fn spec_legacy_checks_allow_only_recognized_package_directories_to_be_replaced() {
        let checkout = Checkout::new(&["cheat-menu"]);
        let legacy = Spec {
            id: "external-mod",
            legacy_package: Some(|folder| folder.join("legacy-signature").is_file()),
            form: Form::Package { extras: &[] },
            ..SPECS[0]
        };
        let folder = checkout.mods.join(legacy.id);
        write(&folder.join(legacy.library), "old library");
        let built = Built { library: checkout.home.path().join("built.so"), extras: checkout.source.folder(&legacy) };
        write(&built.library, "new library");
        assert!(checkout.source.place(&legacy, &built, &checkout.mods).is_err());
        assert_eq!(read(&folder.join(legacy.library)).as_deref(), Some("old library"));

        write(&folder.join("legacy-signature"), "recognized");
        fs::create_dir_all(&checkout.other).unwrap();
        std::os::unix::fs::symlink(&folder, checkout.other.join(legacy.id)).unwrap();
        assert!(checkout.source.place(&legacy, &built, &checkout.other).is_err());
        checkout.source.place(&legacy, &built, &checkout.mods).unwrap();
        assert_eq!(read(&folder.join(legacy.library)).as_deref(), Some("new library"));
        assert!(folder.join(MARK).is_file());
    }

    #[test]
    fn a_development_build_leaves_alone_the_mods_folder_the_installed_pengvin_loads() {
        let mut checkout = Checkout::new(&["cheat-menu"]);
        let cheat_menu = spec("cheat-menu").unwrap();
        let installed = checkout.mods.clone();
        assert_eq!(checkout.source.refuses_beside(cheat_menu, &installed, Some(&installed)), None, "an installed PengVIn builds there");
        checkout.source.store = None;
        assert!(checkout.source.refuses_beside(cheat_menu, &installed, Some(&installed)).is_some());
        assert_eq!(checkout.source.refuses_beside(cheat_menu, &checkout.other, Some(&installed)), None);
        assert_eq!(checkout.source.refuses_beside(cheat_menu, &installed, None), None, "with nothing installed");
        assert!(checkout.source.refuses_beside(spec("villain-wear").unwrap(), &checkout.other, None).is_some(), "not in its source");
    }

    #[test]
    fn a_build_is_for_its_own_folder_and_what_it_depends_on_and_nothing_else() {
        let checkout = Checkout::new(&["cheat-menu", "villain-wear"]);
        let menu = spec("cheat-menu").unwrap();
        let wear = spec("villain-wear").unwrap();
        let keys = || (checkout.source.key(menu).unwrap(), checkout.source.key(wear).unwrap());
        let before = keys();

        checkout.change("cheat-menu");
        let after = keys();
        assert_ne!(after.0, before.0, "its own folder");
        assert_eq!(after.1, before.1, "another mod's folder");

        write(&checkout.source.root.join("crates/pengvin-mod/src/lib.rs"), "api\n");
        write(&checkout.source.root.join("crates/pengvin-canvas/src/font.bin"), "font\n");
        checkout.commit();
        let api = keys();
        assert_ne!(api.0, after.0, "the mod API");
        assert_ne!(api.1, after.1, "the mod API");

        write(&checkout.source.root.join("crates/pengvin-canvas/src/font.bin"), "another font\n");
        checkout.commit();
        assert_eq!(keys(), api, "PengVIn's own code");
    }

    #[test]
    fn a_later_version_has_higher_numbers_or_is_the_release_of_a_pre_release() {
        let cases = [
            // Kerosene 0.12.0 installed, 0.13.1 in the source.
            ("0.13.1-alpha", "0.12.0-alpha", true),
            ("0.12.0-alpha", "0.12.0-alpha", false),
            ("0.12.0-alpha", "0.13.1-alpha", false),
            ("1.10.0", "1.9.0", true),
            ("0.2.0", "0.1.9", true),
            ("v0.2.0", "0.1.0", true),
            ("0.13.1", "0.13.1-alpha", true),
            ("0.13.1-alpha", "0.13.1", false),
            ("0.13.1-beta", "0.13.1-alpha", true),
            ("1.0", "1.0.0", false),
            ("1.0.1", "1.0", true),
            ("0.2.0+build.2", "0.2.0+build.1", false),
            // What doesn't read as a version is never later, nor earlier.
            ("0.2.0", "", false),
            ("0.2.0", "custom", false),
            ("nightly", "0.1.0", false),
        ];
        for (latest, installed, want) in cases {
            assert_eq!(newer(latest, installed), want, "{latest} after {installed}");
        }
    }

    #[test]
    fn a_mod_s_version_is_the_one_its_source_declares() {
        let kerosene = spec(KEROSENE).unwrap();
        let menu = spec("cheat-menu").unwrap();
        let header = |version: &str| format!("#pragma once\n#define KEROSENE_VERSION_TAG    \"alpha\"\n#define KEROSENE_VERSION_STRING {version} // shown\n");
        let cases: [(&Spec, &str, String, Option<&str>); 6] = [
            (kerosene, "upstream/src/version.h", header("\"0.13.1-alpha\""), Some("0.13.1-alpha")),
            (kerosene, "upstream/src/version.h", header("\"\""), None),
            (kerosene, "upstream/src/version.h", "#define KEROSENE_VERSION_STRINGS \"9.9.9\"\n".to_owned(), None),
            (menu, "mod.toml", "name = 'Cheat Menu'\nversion = '0.2.0'\nlibrary = 'libcheat_menu.so'\n".to_owned(), Some("0.2.0")),
            (menu, "mod.toml", "name = 'Cheat Menu'\nlibrary = 'libcheat_menu.so'\n".to_owned(), None),
            (menu, "mod.toml", "version = \n".to_owned(), None),
        ];
        for (spec, file, text, want) in cases {
            let root = tempfile::tempdir().unwrap();
            write(&root.path().join(spec.folder).join(file), &text);
            assert_eq!(declared(root.path(), spec).as_deref(), want, "{text:?}");
        }
        assert_eq!(declared(tempfile::tempdir().unwrap().path(), kerosene), None, "no source");
    }

    #[test]
    fn building_a_mod_again_replaces_its_build_and_keeps_its_switch_and_data_unless_it_fails() {
        // (mod, switched on, the library a build replaces, a file of the player's in its data)
        let cases = [
            (KEROSENE, true, "Kerosene.so", ".pengvin/data/Kerosene/settings.ini"),
            (KEROSENE, false, "Kerosene.so.disabled", ".pengvin/data/Kerosene/settings.ini"),
            ("cheat-menu", true, "cheat-menu/libcheat_menu.so", ".pengvin/data/cheat-menu/config.toml"),
            ("cheat-menu", false, "cheat-menu/libcheat_menu.so", ".pengvin/data/cheat-menu/config.toml"),
        ];
        for (id, on, library, data) in cases {
            let checkout = Checkout::new(&[id]);
            let spec = spec(id).unwrap();
            let folder = checkout.source.folder(spec);
            write(&folder.join("upstream/data/locations.txt"), "shipped\n");
            write(&folder.join("data/README.md"), "shipped\n");
            checkout.commit();
            let mods = &checkout.mods;
            write(&mods.join(library), "0.12.0");
            if let Form::Package { .. } = spec.form {
                write(&mods.join(id).join(MARK), "");
                save_enabled_override(mods, id, on).unwrap();
            }
            write(&mods.join(data), "mine\n");
            assert!(spec.built(mods, library), "{id} on {on}: PengVIn's build");
            let state = || (read(&mods.join(library)), spec.switched_on(mods), read(&mods.join(data)));

            // It does not build: the one there stays as it was.
            let broken = Spec { build_check: Some(|| Some("no compiler".to_owned())), form: Form::Package { extras: &[] }, ..SPECS[0] };
            let broken = Spec { id: spec.id, folder: spec.folder, ..broken };
            let before = state();
            assert!(checkout.source.build(&broken, None).is_err(), "{id} on {on}");
            assert_eq!(state(), before, "{id} on {on}");

            let library_built = checkout.home.path().join("built.so");
            write(&library_built, "0.13.1");
            let key = checkout.source.key(spec).unwrap();
            checkout.source.keep(&checkout.store, spec, &key, &library_built).unwrap();
            let built = checkout.source.build(spec, None).unwrap();
            checkout.source.place(spec, &built, mods).unwrap();

            assert_eq!(state(), (Some("0.13.1".to_owned()), on, Some("mine\n".to_owned())), "{id} on {on}");
        }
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
