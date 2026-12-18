//! The disk space PengVIn's own leftovers take, and the commands that free it: the earlier builds
//! of its crates that cargo keeps from every update, and the logs of old runs.
//!
//! Nothing is removed until the player has seen the exact commands and confirmed them. A confirmed
//! cleanup looks again, holding the locks that keep updates, mod builds and runs out, and runs the
//! commands only when they, and every path they remove, are still what the player saw. The
//! commands run as they are shown, with no shell.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result, anyhow, bail, ensure};
use pengvin_core::paths;

/// rm takes this many files a command, so a long list stays under the system's argument limit.
const FILES_PER_RM: usize = 200;

#[derive(Clone, Debug, PartialEq, Eq)]
enum Source {
    /// The installer's checkout (`<data home>/build`) and cargo's target folder (`<data home>/target`).
    Builds { root: PathBuf, target: PathBuf },
    /// A run logs folder.
    Logs { folder: PathBuf },
}

/// A cleanup to show the player: the commands it runs, in order, and what they remove.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cleanup {
    source: Source,
    /// Each command's program, then its arguments.
    commands: Vec<Vec<OsString>>,
    /// Every path the commands remove, sorted.
    removed: Vec<PathBuf>,
    pub bytes: u64,
    pub files: usize,
}

pub enum Confirmed {
    Freed {
        bytes: u64,
        files: usize,
    },
    /// What the commands would remove is no longer what the player saw: this is the cleanup now,
    /// if anything is left to remove. Nothing was run.
    Changed(Option<Cleanup>),
}

impl Cleanup {
    pub fn is_builds(&self) -> bool {
        matches!(self.source, Source::Builds { .. })
    }

    /// The commands as a shell would read them, each path on a continued line of its own.
    pub fn shown(&self) -> String {
        let mut shown = String::new();
        for command in &self.commands {
            for (index, arg) in command.iter().enumerate() {
                let arg = arg.to_string_lossy();
                if index > 0 {
                    shown.push_str(if arg.starts_with('/') {
                        " \\\n    "
                    } else {
                        " "
                    });
                }
                shown.push_str(&quoted(&arg));
            }
            shown.push('\n');
        }
        shown.pop();
        shown
    }

    /// The folder every removed path is in.
    pub fn folder(&self) -> &Path {
        match &self.source {
            Source::Builds { target, .. } => target,
            Source::Logs { folder } => folder,
        }
    }

    fn plan(&self) -> Result<Option<Self>> {
        match &self.source {
            Source::Builds { root, target } => builds_in(root, target),
            Source::Logs { folder } => logs(folder),
        }
    }

    fn run(&self) -> Result<()> {
        for command in &self.commands {
            let (program, args) = command.split_first().context("an empty command")?;
            let mut child = Command::new(program);
            child.args(args).stdin(Stdio::null());
            if let Source::Builds { root, .. } = &self.source {
                // In the checkout, rustup picks the toolchain the build was made with.
                child
                    .current_dir(root)
                    .env("PATH", crate::mod_builds::search_path());
            }
            let output = child
                .output()
                .with_context(|| program.to_string_lossy().into_owned())?;
            if !output.status.success() {
                let said = String::from_utf8_lossy(&output.stderr);
                let why = said
                    .lines()
                    .rev()
                    .find(|line| !line.trim().is_empty())
                    .unwrap_or("no output");
                bail!(
                    "{} stopped ({}): {}",
                    program.to_string_lossy(),
                    output.status,
                    why.trim()
                );
            }
        }
        Ok(())
    }
}

/// Runs `approved` once it is still what the player saw, holding the lock it needs: the
/// installer's for builds, so no update or mod build writes to the target folder meanwhile, and
/// the run lock for logs, so no run writes a log meanwhile.
pub fn confirm(approved: &Cleanup) -> Result<Confirmed> {
    let _locked: Box<dyn std::any::Any> = match &approved.source {
        Source::Builds { .. } => Box::new(crate::mod_builds::lock()?),
        Source::Logs { .. } => Box::new(
            crate::run::session::take_run_lock(&paths::state_home(), "pengvin gui", None)
                .map_err(|_| anyhow!("Close the title, then try again."))?,
        ),
    };
    let now = approved.plan()?;
    if now.as_ref() != Some(approved) {
        return Ok(Confirmed::Changed(now));
    }
    approved.run()?;
    Ok(Confirmed::Freed {
        bytes: approved.bytes,
        files: approved.files,
    })
}

/// The installed PengVIn's earlier builds, if its checkout and target folder are there.
pub fn builds() -> Result<Option<Cleanup>> {
    let home = paths::data_home();
    builds_in(&home.join("build"), &home.join("target"))
}

fn clean(manifest: &Path, target: &Path) -> Vec<OsString> {
    let mut command: Vec<OsString> = [
        "cargo",
        "clean",
        "--release",
        "--workspace",
        "--locked",
        "--offline",
        "--manifest-path",
    ]
    .map(OsString::from)
    .to_vec();
    command.push(manifest.into());
    command.push("--target-dir".into());
    command.push(target.into());
    command
}

/// What `cargo clean --workspace` removes: every build of PengVIn's own crates, mods included,
/// which the next update or mod build makes again. The crates PengVIn uses from crates.io stay.
/// cargo lists the paths itself, in a dry run of the same command.
fn builds_in(root: &Path, target: &Path) -> Result<Option<Cleanup>> {
    let manifest = root.join("Cargo.toml");
    if !manifest.is_file() || !target.is_dir() {
        return Ok(None);
    }
    for folder in [root, target] {
        let linked = fs::symlink_metadata(folder)
            .with_context(|| folder.display().to_string())?
            .file_type()
            .is_symlink();
        ensure!(
            !linked,
            "{} is a link to another folder, so PengVIn does not clean it.",
            folder.display()
        );
    }
    let command = clean(&manifest, target);
    let output = Command::new(&command[0])
        .args(&command[1..2])
        .args(["--dry-run", "--verbose"])
        .args(&command[2..])
        .current_dir(root)
        .env("PATH", crate::mod_builds::search_path())
        .stdin(Stdio::null())
        .output()
        .context("cargo")?;
    if !output.status.success() {
        let said = String::from_utf8_lossy(&output.stderr);
        let why = said
            .lines()
            .rev()
            .find(|line| !line.trim().is_empty())
            .unwrap_or("no output");
        bail!("cargo could not list the earlier builds: {}", why.trim());
    }
    let removed = listed(&String::from_utf8_lossy(&output.stdout), target)?;
    if removed.is_empty() {
        return Ok(None);
    }
    no_links_above(&removed, target)?;
    let (bytes, files) = measure(&removed);
    Ok(Some(Cleanup {
        source: Source::Builds {
            root: root.to_path_buf(),
            target: target.to_path_buf(),
        },
        commands: vec![command],
        removed,
        bytes,
        files,
    }))
}

/// The paths a dry run of `cargo clean --release` lists, one a line. Every one must be inside
/// `<target>/release`: a path anywhere else refuses the whole cleanup.
fn listed(stdout: &str, target: &Path) -> Result<Vec<PathBuf>> {
    let release = target.join("release");
    let mut paths = Vec::new();
    for line in stdout.lines().filter(|line| !line.is_empty()) {
        let path = PathBuf::from(line);
        let inside = path.strip_prefix(&release).is_ok_and(|rest| {
            rest.components().next().is_some()
                && rest
                    .components()
                    .all(|part| matches!(part, Component::Normal(_)))
        });
        ensure!(
            inside,
            "cargo would remove {}, outside {}, so nothing is removed.",
            path.display(),
            release.display()
        );
        paths.push(path);
    }
    paths.sort();
    paths.dedup();
    Ok(paths)
}

/// Refuses when a folder between `target` and any of `paths` is a link: removing through it
/// would remove from wherever it points.
fn no_links_above(paths: &[PathBuf], target: &Path) -> Result<()> {
    let mut checked = std::collections::HashSet::new();
    for path in paths {
        for folder in path
            .ancestors()
            .skip(1)
            .take_while(|folder| *folder != target)
        {
            if !checked.insert(folder.to_path_buf()) {
                break;
            }
            let real = fs::symlink_metadata(folder).is_ok_and(|data| data.file_type().is_dir());
            ensure!(
                real,
                "{} is not a plain folder, so nothing is removed.",
                folder.display()
            );
        }
    }
    Ok(())
}

/// The size and number of the files among `paths`, without following links.
/// cargo lists some folders without what they hold, which goes with them: their files count too,
/// each once, however often it is listed.
fn measure(paths: &[PathBuf]) -> (u64, usize) {
    let mut counted = std::collections::HashSet::new();
    let mut waiting: Vec<PathBuf> = paths.to_vec();
    let (mut bytes, mut files) = (0, 0);
    while let Some(path) = waiting.pop() {
        let Ok(data) = fs::symlink_metadata(&path) else {
            continue;
        };
        if data.is_dir() {
            waiting.extend(
                fs::read_dir(&path)
                    .into_iter()
                    .flatten()
                    .flatten()
                    .map(|entry| entry.path()),
            );
        } else if data.is_file() && counted.insert(path) {
            bytes += data.len();
            files += 1;
        }
    }
    (bytes, files)
}

/// A run's name, `<date>-<time>-<process id>`, as `pengvin run` gives it: ordered by when it started.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Run {
    started: String,
    process: u64,
}

/// The files every run writes to the logs folder: its log, the kernel's lines from it, and its record.
const RUN_FILES: [&str; 3] = [".kernel.log", ".log", ".json"];

/// The run whose file `name` is, when it is one of the files every run writes.
fn run_of(name: &str) -> Option<Run> {
    let stem = RUN_FILES.iter().find_map(|kind| name.strip_suffix(kind))?;
    let (started, process) = stem.rsplit_once('-')?;
    let (date, time) = started.split_once('-')?;
    let digits = |text: &str, len: usize| {
        text.len() == len && text.bytes().all(|byte| byte.is_ascii_digit())
    };
    let process_ok = !process.is_empty()
        && process.len() <= 10
        && process.bytes().all(|byte| byte.is_ascii_digit());
    (digits(date, 8) && digits(time, 6) && process_ok).then(|| Run {
        started: started.to_owned(),
        process: process.parse().unwrap_or(0),
    })
}

/// The logs of every run but the newest, and the one `last.log` and `last.json` point to. Only
/// the files a run writes are removed, by their exact names; anything else in the folder, a
/// benchmark's files, captures, GPU dumps and screenshots included, stays.
pub fn logs(folder: &Path) -> Result<Option<Cleanup>> {
    if !folder.is_dir() {
        return Ok(None);
    }
    let mut runs: BTreeMap<Run, Vec<PathBuf>> = BTreeMap::new();
    for entry in fs::read_dir(folder).with_context(|| folder.display().to_string())? {
        let entry = entry.with_context(|| folder.display().to_string())?;
        let Some(run) = entry.file_name().to_str().and_then(run_of) else {
            continue;
        };
        // The entry's own type, so a link is never taken for the file it points to.
        if entry.file_type().is_ok_and(|kind| kind.is_file()) {
            runs.entry(run).or_default().push(entry.path());
        }
    }
    let mut kept: Vec<Run> = runs.keys().next_back().cloned().into_iter().collect();
    for link in ["last.log", "last.json"] {
        if let Some(run) = fs::read_link(folder.join(link)).ok().and_then(|to| {
            to.file_name()
                .and_then(|name| name.to_str())
                .and_then(run_of)
        }) {
            kept.push(run);
        }
    }
    let mut removed: Vec<PathBuf> = runs
        .into_iter()
        .filter(|(run, _)| !kept.contains(run))
        .flat_map(|(_, files)| files)
        .collect();
    if removed.is_empty() {
        return Ok(None);
    }
    removed.sort();
    let commands = removed
        .chunks(FILES_PER_RM)
        .map(|files| {
            let mut command = vec![OsString::from("rm"), OsString::from("--")];
            command.extend(files.iter().map(|file| file.as_os_str().to_owned()));
            command
        })
        .collect();
    let (bytes, files) = measure(&removed);
    Ok(Some(Cleanup {
        source: Source::Logs {
            folder: folder.to_path_buf(),
        },
        commands,
        removed,
        bytes,
        files,
    }))
}

/// `text` as a shell reads it back: as it is when it holds nothing a shell treats specially, else
/// in single quotes.
fn quoted(text: &str) -> String {
    let plain = !text.is_empty()
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_-./=:+,@%".contains(&byte));
    if plain {
        text.to_owned()
    } else {
        format!("'{}'", text.replace('\'', r"'\''"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path) {
        fs::write(path, b"0123456789").unwrap();
    }

    fn names(cleanup: &Cleanup) -> Vec<String> {
        cleanup
            .removed
            .iter()
            .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn old_logs_go_and_the_newest_run_the_last_links_and_other_files_stay() {
        let folder = tempfile::tempdir().unwrap();
        let dir = folder.path();
        for name in [
            "20261210-101010-4242.log",
            "20261210-101010-4242.kernel.log",
            "20261210-101010-4242.json",
            "20261211-090000-7.log",
            "20261211-090000-7.json",
            "20261212-120000-99.log",
            "20261218-150000-1.log",
            "20261218-150000-1.json",
            "20261210-101010-4242.gpu.dump",
            "20261210-101010-4242.pvprof",
            "0123456789abcdef0123456789abcdef.log",
            "notes.log",
            "my-20261210-101010-1.log",
        ] {
            write(&dir.join(name));
        }
        fs::create_dir(dir.join("20261210-101010-4242.shots")).unwrap();
        fs::create_dir(dir.join("20261209-101010-1.log")).unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        write(&elsewhere.path().join("20261201-000000-1.log"));
        std::os::unix::fs::symlink(
            elsewhere.path().join("20261201-000000-1.log"),
            dir.join("20261201-000000-1.log"),
        )
        .unwrap();
        std::os::unix::fs::symlink("20261211-090000-7.log", dir.join("last.log")).unwrap();

        let cleanup = logs(dir).unwrap().unwrap();

        assert_eq!(
            names(&cleanup),
            [
                "20261210-101010-4242.json",
                "20261210-101010-4242.kernel.log",
                "20261210-101010-4242.log",
                "20261212-120000-99.log",
            ]
        );
        assert_eq!((cleanup.files, cleanup.bytes), (4, 40));
        assert!(elsewhere.path().join("20261201-000000-1.log").is_file());
    }

    #[test]
    fn logs_are_removed_by_their_exact_paths_in_commands_of_bounded_length() {
        let folder = tempfile::tempdir().unwrap();
        for second in 0..=FILES_PER_RM {
            write(&folder.path().join(format!(
                "20261210-1000{:02}-{}.log",
                second % 60,
                second + 1
            )));
        }

        let cleanup = logs(folder.path()).unwrap().unwrap();

        assert_eq!(
            cleanup.commands.len(),
            1,
            "{} files fit one command",
            FILES_PER_RM
        );
        let command = &cleanup.commands[0];
        assert_eq!(&command[..2], ["rm", "--"]);
        assert_eq!(
            command[2..].iter().map(PathBuf::from).collect::<Vec<_>>(),
            cleanup.removed
        );
        let joined: Vec<String> = command
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            cleanup.shown().replace(" \\\n    ", " "),
            joined.join(" "),
            "what is shown is what runs"
        );
        assert!(
            cleanup
                .removed
                .iter()
                .all(|path| path.parent() == Some(folder.path()))
        );
    }

    #[test]
    fn nothing_to_remove_is_no_cleanup() {
        let folder = tempfile::tempdir().unwrap();
        write(&folder.path().join("20261218-150000-1.log"));
        assert_eq!(logs(folder.path()).unwrap(), None);
        assert_eq!(logs(&folder.path().join("missing")).unwrap(), None);
    }

    #[test]
    fn a_path_cargo_lists_outside_the_release_folder_refuses_the_cleanup() {
        let target = Path::new("/data/PengVIn/target");
        let cases = [
            (
                "inside",
                "/data/PengVIn/target/release/build/pengvin/0a1b/out/x.rlib\n",
                true,
            ),
            (
                "the release folder itself",
                "/data/PengVIn/target/release\n",
                false,
            ),
            ("the target folder", "/data/PengVIn/target\n", false),
            ("a sibling", "/data/PengVIn/saves/slot1\n", false),
            (
                "climbing out",
                "/data/PengVIn/target/release/../../saves\n",
                false,
            ),
            ("relative", "release/build/x\n", false),
            (
                "one bad line among good",
                "/data/PengVIn/target/release/build/a\n/home/me\n",
                false,
            ),
        ];
        for (name, stdout, accepted) in cases {
            assert_eq!(listed(stdout, target).is_ok(), accepted, "case {name}");
        }
    }

    #[test]
    fn a_linked_folder_inside_the_target_refuses_the_cleanup() {
        let target = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let build = target.path().join("release/build");
        fs::create_dir_all(build.join("pengvin/0a1b")).unwrap();
        write(&build.join("pengvin/0a1b/x.rlib"));
        write(&elsewhere.path().join("saved.txt"));
        std::os::unix::fs::symlink(elsewhere.path(), build.join("linked")).unwrap();

        let real = [
            build.join("pengvin/0a1b/x.rlib"),
            build.join("pengvin/0a1b"),
        ];
        let through_link = [
            build.join("pengvin/0a1b/x.rlib"),
            build.join("linked/saved.txt"),
        ];

        assert!(no_links_above(&real, target.path()).is_ok());
        assert!(no_links_above(&through_link, target.path()).is_err());
    }

    #[test]
    fn a_listed_folder_counts_what_it_holds_once_without_following_links() {
        let target = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let unit = target.path().join("release/build/pengvin/0a1b");
        fs::create_dir_all(unit.join("out")).unwrap();
        write(&unit.join("out/a.rlib"));
        write(&unit.join("fingerprint"));
        write(&elsewhere.path().join("big.bin"));
        std::os::unix::fs::symlink(elsewhere.path(), unit.join("out/linked")).unwrap();

        let listed = [unit.clone(), unit.join("out/a.rlib")];

        assert_eq!(measure(&listed), (20, 2));
    }

    #[test]
    fn shown_commands_read_back_as_the_same_arguments() {
        let cases = [
            (
                "/home/me/.local/share/PengVIn/target",
                "/home/me/.local/share/PengVIn/target",
            ),
            ("/home/me/My Games/runs", "'/home/me/My Games/runs'"),
            ("/home/me/it's", r"'/home/me/it'\''s'"),
            ("$HOME;rm", "'$HOME;rm'"),
            ("", "''"),
        ];
        for (text, shown) in cases {
            assert_eq!(quoted(text), shown, "case {text:?}");
        }
    }
}
