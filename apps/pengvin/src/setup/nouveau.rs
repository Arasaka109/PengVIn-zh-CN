//! The patched Nouveau module NVK needs to share the title's memory with an NVIDIA card, built for the running kernel.

use std::fs::File;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use pengvin_core::config::en;
use sha2::{Digest, Sha256};

use super::sdk::{self, Download};
use super::tool::{self, Need, tool};
use crate::run::Reporter;
use crate::run::failure::{At, Failure};
use crate::settings::Settings;

macro_rules! patches {
    ($($name:literal),* $(,)?) => {
        [$(($name, include_bytes!(concat!("../../../../patches/nvidia/", $name)).as_slice())),*]
    };
}

const SCRIPT: &str = "build-nouveau.sh";
const FILES: [(&str, &[u8]); 20] = patches![
    "build-nouveau.sh",
    "nouveau.patch",
    "nouveau-pages.patch",
    "nouveau-queue.patch",
    "nouveau-copies.patch",
    "nouveau-clocks.patch",
    "nouveau-l2.patch",
    "nouveau-beside.patch",
    "nouveau-page-switch.patch",
    "nouveau-page-waits.patch",
    "nouveau-page-order.patch",
    "nouveau-page-faults.patch",
    "nouveau-page-refs.patch",
    "nouveau-preempt.patch",
    "nouveau-card-memory.patch",
    "nouveau-ram-in-l2.patch",
    "nouveau-evict.patch",
    "nouveau-own-room.patch",
    "nouveau-flush.patch",
    "nouveau-finished.patch",
];
const NEEDED: [&str; 2] = ["drivers/gpu/drm/nouveau", "include/uapi/drm/nouveau_drm.h"];

struct Source {
    version: (u32, u32),
    release: &'static str,
    sha256: &'static str,
}

const SOURCES: [Source; 3] = [
    Source { version: (7, 2), release: "7.2.15", sha256: "d0f6b1d7324c937ccaeb5c4ca7084bfcf71db2edb3e2d3a31f0ad83a681809ab" },
    Source { version: (7, 3), release: "7.3", sha256: "87363c24f10e06321eb362765521094e94471f6bff8bce2d6b3e40f39f004953" },
    Source { version: (7, 4), release: "7.4", sha256: "59e4a4492710120c2bbbb4308a230137d40e5c3addfda656ef443153f02c5db6" },
];

impl Source {
    fn of(kernel: &str) -> Option<&'static Self> {
        let mut parts = kernel.split('.');
        let major = parts.next()?.parse().ok()?;
        let minor: String = parts.next()?.chars().take_while(char::is_ascii_digit).collect();
        let version = (major, minor.parse().ok()?);
        SOURCES.iter().find(|source| source.version == version)
    }

    fn name(&self) -> String {
        format!("linux-{}", self.release)
    }

    fn download(&self) -> Download {
        let name = format!("{}.tar.xz", self.name());
        Download { url: format!("https://cdn.kernel.org/pub/linux/kernel/v{}.x/{name}", self.version.0), name, sha256: self.sha256 }
    }
}

pub fn root(settings: &Settings) -> PathBuf {
    settings.paths.deps.join("nouveau")
}

fn running() -> String {
    std::fs::read_to_string("/proc/sys/kernel/osrelease").unwrap_or_default().trim().to_owned()
}

/// The headers of `kernel`. Fedora links them by their full path, which a Distrobox has under `/run/host`.
fn headers(kernel: &str) -> PathBuf {
    let host = tool::host();
    let build = host.join("lib/modules").join(kernel).join("build");
    let linked = build.read_link().ok().and_then(|to| Some(host.join(to.strip_prefix("/").ok()?)));
    linked.unwrap_or(build)
}

/// Whether PengVIn's changes apply to the kernel this computer runs.
pub fn supported() -> bool {
    Source::of(&running()).is_some()
}

pub fn downloads() -> Vec<Download> {
    Source::of(&running()).map(Source::download).into_iter().collect()
}

pub struct Module {
    root: PathBuf,
    kernel: String,
}

impl Module {
    pub fn of(settings: &Settings) -> Self {
        Self { root: root(settings), kernel: running() }
    }

    fn folder(&self) -> PathBuf {
        self.root.join(&self.kernel)
    }

    pub fn file(&self) -> PathBuf {
        self.folder().join("nouveau.ko")
    }

    fn stamp(&self) -> PathBuf {
        self.folder().join("patches")
    }

    pub fn present(&self) -> bool {
        self.file().is_file()
    }

    pub fn current(&self) -> bool {
        self.present() && std::fs::read_to_string(self.stamp()).is_ok_and(|stamp| stamp == patches())
    }

    pub fn plan(&self) -> String {
        if self.current() {
            return "current".into();
        }
        match Source::of(&self.kernel) {
            Some(source) => format!("would fetch {} and build the Nouveau module in {}", source.name(), self.folder().display()),
            None => format!("cannot build for Linux {}", self.kernel),
        }
    }

    pub fn build(&self, reporter: &Reporter) -> Result<(), Failure> {
        if self.current() {
            reporter.note(&format!("nouveau: current in {}", self.folder().display()));
            return Ok(());
        }
        let Some(source) = Source::of(&self.kernel) else {
            return Err(Failure::Requirement(en("The Nouveau module builds on Linux 7.2, 7.3 and 7.4 only.").into()));
        };
        let headers = headers(&self.kernel);
        let Ok(config) = std::fs::read_to_string(headers.join(".config")) else {
            return Err(Failure::Requirement(
                en("Install the headers of the kernel you are running (linux-headers or kernel-devel), then try again.").into(),
            ));
        };
        tool::require("nouveau", &needs(&config))?;
        std::fs::create_dir_all(&self.root).at(self.root.display())?;
        self.forget_old_kernels();
        let temp = tempfile::tempdir_in(&self.root).at(self.root.display())?;
        let tree = self.source(source, temp.path(), reporter)?;
        let patches = temp.path().join("patches");
        std::fs::create_dir(&patches).at(patches.display())?;
        for (name, content) in FILES {
            std::fs::write(patches.join(name), content).at(name)?;
        }
        let script = patches.join(SCRIPT);
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).at(script.display())?;
        let log_file = self.root.join("build.log");
        let mut log = File::create(&log_file).at(log_file.display())?;
        reporter.installing(en("Building the Nouveau module…"));
        let built = temp.path().join("nouveau.ko");
        let threads = std::thread::available_parallelism().map_or(4, std::num::NonZero::get);
        let mut command = Command::new("bash");
        command.arg(&script).args([&tree, &built, &headers]).arg(threads.to_string());
        tool::logged(command, &mut log, "Nouveau", reporter)
            .map_err(|why| Failure::Build(format!("The Nouveau module did not build for Linux {}. The log is {}.\n{why}", self.kernel, log_file.display())))?;
        let folder = self.folder();
        std::fs::create_dir_all(&folder).at(folder.display())?;
        let _ = std::fs::remove_file(self.stamp());
        std::fs::rename(&built, self.file()).at(self.file().display())?;
        std::fs::write(self.stamp(), self::patches()).at(self.stamp().display())
    }

    /// The part of the kernel's source the module is made from: the archive is large, so only that is kept.
    fn source(&self, source: &Source, temp: &Path, reporter: &Reporter) -> Result<PathBuf, Failure> {
        let kept = self.root.join(source.name());
        if NEEDED.iter().all(|path| kept.join(path).exists()) {
            return Ok(kept);
        }
        super::remove_path(&kept)?;
        let file = source.download();
        let archive = temp.join(&file.name);
        reporter.installing(en("Downloading the kernel’s source…"));
        sdk::fetch(&file.url, file.sha256, &archive, reporter)?;
        let tree = temp.join(source.name());
        reporter.installing(en("Unpacking the kernel’s source…"));
        let mut unpack = Command::new("tar");
        unpack.arg("-xJf").arg(&archive).arg("-C").arg(temp).args(NEEDED.map(|path| format!("{}/{path}", source.name())));
        tool::shows(&mut unpack, reporter).map_err(Failure::Source)?;
        std::fs::remove_file(&archive).at(archive.display())?;
        std::fs::rename(&tree, &kept).at(kept.display())?;
        Ok(kept)
    }

    fn forget_old_kernels(&self) {
        let installed = tool::host().join("lib/modules");
        let folders = std::fs::read_dir(&self.root).into_iter().flatten().flatten();
        for folder in folders.filter(|folder| folder.path().join("nouveau.ko").is_file()) {
            if folder.file_name().to_str() != Some(&self.kernel) && !installed.join(folder.file_name()).is_dir() {
                let _ = std::fs::remove_dir_all(folder.path());
            }
        }
    }
}

fn patches() -> String {
    let mut hash = Sha256::new();
    for (name, content) in FILES {
        hash.update(name.as_bytes());
        hash.update((content.len() as u64).to_le_bytes());
        hash.update(content);
    }
    hash.finalize().iter().map(|byte| format!("{byte:02x}")).collect()
}

fn needs(config: &str) -> Vec<Need> {
    let mut needs = vec![
        tool("bash", "bash", "bash", "bash"),
        tool("curl", "curl", "curl", "curl"),
        tool("git", "git", "git", "git"),
        tool("make", "make", "make", "make"),
        tool("tar", "tar", "tar", "tar"),
        tool("xz", "xz", "xz", "xz-utils"),
        tool("modinfo", "kmod", "kmod", "kmod"),
    ];
    if config.lines().any(|line| line == "CONFIG_CC_IS_CLANG=y") {
        needs.extend([
            tool("clang", "clang", "clang", "clang"),
            tool("ld.lld", "lld", "lld", "lld"),
            tool("llvm-strip", "llvm", "llvm", "llvm"),
        ]);
    } else {
        needs.extend([tool("gcc", "gcc", "gcc", "gcc"), tool("strip", "binutils", "binutils", "binutils")]);
    }
    needs
}
