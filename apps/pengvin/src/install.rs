use std::path::{Path, PathBuf};
use std::process::Command;

use pengvin_core::paths;

use crate::revision;
use crate::run::Reporter;
use crate::run::failure::{At, Failure};
use crate::setup::tool;

pub mod kerosene;
pub mod steam;

const EXE: &str = "pengvin";
const ENTRY: &str = "applications/pengvin.desktop";
const TITLE_ENTRY: &str = "applications/pengvin-title.desktop";
const ICONS: [(&str, &[u8]); 4] = [
    ("icons/hicolor/256x256/apps/pengvin.png", pengvin_gui::ICON),
    ("icons/hicolor/512x512/apps/pengvin.png", pengvin_gui::ICON_LARGE),
    ("icons/hicolor/256x256/apps/pengvin-title.png", pengvin_gui::TITLE_ICON),
    ("icons/hicolor/512x512/apps/pengvin-title.png", pengvin_gui::TITLE_ICON_LARGE),
];

pub(crate) fn versions() -> PathBuf {
    paths::data_home().join("versions")
}

pub fn current() -> PathBuf {
    paths::data_home().join("current")
}

#[derive(clap::Args)]
pub struct Args {
    /// The checkout this program was built from, as install.sh's. Cheat Menu, Villain Wear and
    /// Kerosene are built from it into the mods folders that switch them on, unless an earlier
    /// build of the same source is kept; one switched off waits until a player switches it on.
    #[arg(long, value_name = "FOLDER")]
    pub source: Option<PathBuf>,
    /// What install.sh passed before mods were built on demand: Kerosene's folder (mods/kerosene)
    /// of the checkout, from which it had built every mod beside this program.
    #[arg(long, value_name = "FOLDER", hide = true)]
    pub kerosene: Option<PathBuf>,
}

impl Args {
    /// The checkout, and the folder an older install.sh built the mods into.
    fn checkout(&self) -> Option<(PathBuf, Option<PathBuf>)> {
        if let Some(source) = &self.source {
            return Some((source.clone(), None));
        }
        let source = self.kerosene.as_deref()?.parent()?.parent()?.to_path_buf();
        let exe = std::env::current_exe().ok()?;
        Some((source, exe.parent().map(Path::to_path_buf)))
    }
}

/// The mods folders an update keeps the mods it builds up to date in: the default one, and the one
/// the default profile's `title.mods` names.
fn mods_folders() -> Vec<PathBuf> {
    let mut folders = vec![paths::mods()];
    let named = crate::settings::resolve(None, None, &[])
        .ok()
        .and_then(|resolved| resolved.settings.title.mods.as_deref().map(Path::to_path_buf));
    folders.extend(named.filter(|named| !folders.contains(named)));
    folders
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installed {
    pub commit: String,
    pub exe: PathBuf,
    /// The channel whose update installed this build; Stable when no update recorded one, as for a local build.
    pub channel: Channel,
}

pub fn installed() -> Option<Installed> {
    let folder = std::fs::canonicalize(current()).ok()?;
    let exe = folder.join(EXE);
    let name = folder.file_name()?.to_str()?;
    let commit = name.split_once('-').map_or(name, |(commit, _)| commit).to_owned();
    let channel = channel_of(&folder, &commit);
    exe.is_file().then_some(Installed { commit, exe, channel })
}

/// What install.sh recorded in the build's folder: the branch and the full commit it installed. A record for
/// another commit belongs to an earlier install and does not count.
fn recorded_channel(record: &str, commit: &str) -> Channel {
    match record.trim().split_once(' ') {
        Some(("unstable", full)) if full.len() == 40 && short(full) == commit => Channel::Unstable,
        _ => Channel::Stable,
    }
}

fn channel_of(folder: &Path, commit: &str) -> Channel {
    std::fs::read_to_string(folder.join("channel")).map_or(Channel::Stable, |record| recorded_channel(&record, commit))
}

pub fn runs_installed() -> bool {
    let running = std::env::current_exe().and_then(std::fs::canonicalize).ok();
    running.is_some() && running == installed().map(|installed| installed.exe)
}

pub(crate) fn short(commit: &str) -> &str {
    commit.get(..12).unwrap_or(commit)
}

fn in_use() -> Vec<PathBuf> {
    std::fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|process| std::fs::read_link(process.path().join("exe")).ok())
        .filter_map(|exe| exe.parent().map(Path::to_path_buf))
        .collect()
}

fn prune(keep: &Path) {
    let real = |folder: &Path| std::fs::canonicalize(folder).unwrap_or_else(|_| folder.to_path_buf());
    let (keep, running) = (real(keep), in_use());
    for version in std::fs::read_dir(versions()).into_iter().flatten().flatten() {
        let folder = real(&version.path());
        if folder != keep && !running.contains(&folder) {
            let _ = std::fs::remove_dir_all(folder);
        }
    }
}

pub fn install(args: &Args) -> Result<Installed, Failure> {
    let exe = std::env::current_exe().at("this program's own file")?;
    let mut hasher = blake3::Hasher::new();
    hasher
        .update_reader(std::fs::File::open(&exe).at(exe.display())?)
        .at(exe.display())?;
    let name = format!("{}-{}", short(revision::COMMIT), &hasher.finalize().to_hex()[..8]);
    let folder = versions().join(&name);
    let to = folder.join(EXE);
    if !to.is_file() {
        std::fs::create_dir_all(&folder).at(folder.display())?;
        let partial = folder.join(".partial");
        std::fs::copy(&exe, &partial).at(partial.display())?;
        std::fs::rename(&partial, &to).at(to.display())?;
    }
    // The Mods page lists the default mods folder once the install made it, with the mods it offers to build.
    let _ = std::fs::create_dir_all(paths::mods());
    // The mods are extra: whatever happens to them, the install stands.
    if let Some((source, adopt)) = args.checkout() {
        crate::mod_builds::install(&crate::mod_builds::Source::installer(source), &mods_folders(), adopt.as_deref());
    }
    let link = current();
    let next = link.with_file_name(".current");
    let _ = std::fs::remove_file(&next);
    std::os::unix::fs::symlink(Path::new("versions").join(&name), &next).at(next.display())?;
    shortcut(&link.join(EXE))?;
    std::fs::rename(&next, &link).at(link.display())?;
    prune(&folder);
    let commit = short(revision::COMMIT).to_owned();
    Ok(Installed {
        channel: channel_of(&folder, &commit),
        commit,
        exe: to,
    })
}

fn desktop_home() -> PathBuf {
    std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|base| base.is_absolute())
        .unwrap_or_else(|| paths::home().join(".local/share"))
}

fn quoted(path: &Path) -> Result<String, Failure> {
    let refused = |why: &str| Failure::Config(format!("{}: {why}, which an application shortcut cannot name", path.display()));
    let text = path.to_str().ok_or_else(|| refused("not UTF-8"))?;
    if text.chars().any(char::is_control) {
        return Err(refused("control characters"));
    }
    let escaped = text
        .replace('%', "%%")
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('$', "\\$")
        .replace('`', "\\`");
    Ok(format!("\"{escaped}\""))
}

/// The distrobox this process runs in. The menu entries start PengVIn in it again, so that updates
/// and setup keep the box's compilers and libraries, which the host may not have.
struct Distrobox {
    enter: String,
    name: String,
}

impl Distrobox {
    fn current() -> Option<Self> {
        let name = std::env::var("CONTAINER_ID").ok().filter(|name| !name.is_empty())?;
        if !Path::new("/run/.containerenv").exists() && !Path::new("/.dockerenv").exists() {
            return None;
        }
        // A rootful box is entered through sudo, which a menu entry cannot answer.
        let containerenv = std::fs::read_to_string("/run/.containerenv").unwrap_or_default();
        if containerenv.lines().any(|line| line == "rootless=0") {
            return None;
        }
        let enter = std::env::var("DISTROBOX_PATH")
            .ok()
            .filter(|path| path.starts_with('/'))
            .unwrap_or_else(|| "distrobox".to_owned());
        Some(Self { enter, name })
    }
}

pub fn from_host(command: &str) -> String {
    match Distrobox::current() {
        Some(distrobox) if container_name(&distrobox.name) => {
            format!("distrobox enter -n {} -- {command}", distrobox.name)
        }
        _ => command.to_owned(),
    }
}

fn container_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    bytes.next().is_some_and(|first| first.is_ascii_alphanumeric())
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-'))
}

/// The start of an entry's `Exec` line: the executable, entered through the distrobox when there is one.
fn launch(exe: &Path, distrobox: Option<&Distrobox>) -> Result<String, Failure> {
    let exe = quoted(exe)?;
    Ok(match distrobox {
        Some(distrobox) => format!(
            "{} enter -n {} -- {exe}",
            quoted(Path::new(&distrobox.enter))?,
            quoted(Path::new(&distrobox.name))?
        ),
        None => exe,
    })
}

fn shortcut(exe: &Path) -> Result<(), Failure> {
    let home = desktop_home();
    for (path, bytes) in ICONS {
        let icon = home.join(path);
        if let Some(folder) = icon.parent() {
            std::fs::create_dir_all(folder).at(folder.display())?;
        }
        std::fs::write(&icon, bytes).at(icon.display())?;
    }
    let (entry, title_entry) = (home.join(ENTRY), home.join(TITLE_ENTRY));
    if let Some(folder) = entry.parent() {
        std::fs::create_dir_all(folder).at(folder.display())?;
    }
    let exe = launch(exe, Distrobox::current().as_ref())?;
    // Let desktops resolve the running title without adding a second menu item.
    let title = format!(
        "[Desktop Entry]\nType=Application\nName=PengVIn Title\nExec={exe} run\nIcon=pengvin-title\nNoDisplay=true\nStartupWMClass=pengvin-title\nTerminal=false\n"
    );
    std::fs::write(&title_entry, title).at(title_entry.display())?;
    let text = format!(
        "[Desktop Entry]\nType=Application\nName=PengVIn Launcher\nComment=Set up and run the title\nExec={exe} gui\nIcon=pengvin\nCategories=Game;\nStartupWMClass=pengvin\nTerminal=false\n"
    );
    std::fs::write(&entry, text).at(entry.display())
}

/// Whether the application menu entry is there (Remove shortcut takes it out; Add shortcut puts it back).
pub fn has_shortcut() -> bool {
    desktop_home().join(ENTRY).is_file()
}

/// Puts the application menu entry back, for the installed build (`current`), as installing does.
pub fn add_shortcut() -> Result<(), Failure> {
    shortcut(&current().join(EXE))
}

pub fn remove_shortcut() -> Result<(), Failure> {
    let home = desktop_home();
    for path in [ENTRY, TITLE_ENTRY].into_iter().chain(ICONS.map(|(path, _)| path)) {
        let file = home.join(path);
        match std::fs::remove_file(&file) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error).at(file.display()),
            _ => {}
        }
    }
    Ok(())
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Channel {
    #[default]
    Stable,
    Unstable,
}

fn installer(mode: &str, channel: Channel) -> Command {
    let mut command = Command::new("bash");
    command.args(["-c", include_str!("../../../install.sh"), "install.sh", mode]);
    if channel == Channel::Unstable {
        command.arg("--unstable");
    }
    command
}

pub struct Build {
    pub commit: String,
    pub date: String,
    pub subject: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    pub commit: String,
    pub notes: String,
}

pub struct Releases {
    pub offer: Option<Offer>,
    pub previous: Vec<Build>,
}

pub fn available(channel: Channel, refresh: bool) -> Result<Releases, Failure> {
    let current = installed().ok_or_else(|| Failure::Source("No installed build found".into()))?;
    let mut command = installer("--check", channel);
    if refresh {
        command.arg("--refresh");
    }
    let output = command.arg("--history").output().at("update check")?;
    if !output.status.success() {
        let why = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        return Err(if output.status.code() == Some(12) {
            Failure::Requirement(why)
        } else {
            Failure::Fetch(why)
        });
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let (history, notes) = text.split_once('\0').unwrap_or((&text, ""));
    let mut lines = history.lines();
    let newest = lines.next().unwrap_or_default();
    if newest.len() != 40 || !newest.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(Failure::Fetch("Invalid signed release ID".into()));
    }
    let previous = lines
        .filter_map(|line| {
            let mut fields = line.splitn(3, '\t');
            let commit = fields.next()?;
            if commit.len() != 40
                || !commit.bytes().all(|byte| byte.is_ascii_hexdigit())
                || short(commit) == current.commit
            {
                return None;
            }
            Some(Build {
                commit: commit.to_owned(),
                date: fields.next()?.to_owned(),
                subject: fields.next()?.to_owned(),
            })
        })
        .collect();
    Ok(Releases {
        offer: (current.commit != short(newest)).then(|| Offer {
            commit: short(newest).to_owned(),
            notes: notes.trim().to_owned(),
        }),
        previous,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Updated {
    Already(String),
    To(String),
}

pub fn update(
    reporter: &Reporter,
    channel: Channel,
    restore: Option<&str>,
    clean_builds: bool,
) -> Result<Updated, Failure> {
    let previous = installed();
    reporter.note("update: syncing with Radicle");
    let mut command = installer("--update", channel);
    if let Some(commit) = restore {
        command.arg(format!("--restore={commit}"));
    }
    if clean_builds {
        command.arg("--clean-builds");
    }
    if reporter.listens() {
        command
            .arg("--progress")
            .env("CARGO_TERM_PROGRESS_WHEN", "always")
            .env("CARGO_TERM_PROGRESS_WIDTH", "120")
            .env("CARGO_TERM_COLOR", "never");
    }
    let status = tool::status(command, reporter).at("update")?;
    if !status.success() {
        return Err(match status.code() {
            Some(12) => Failure::Requirement("Missing update requirements".into()),
            Some(14) => Failure::Locked("Another update is running".into()),
            Some(20) => Failure::Fetch("Could not fetch a verified release".into()),
            Some(30) => Failure::Source("Could not update the source checkout".into()),
            Some(40) => Failure::Build("Could not install the release".into()),
            _ => Failure::Tool(format!("update: {status}")),
        });
    }
    let current = installed().ok_or_else(|| Failure::Build("No installed build found".into()))?;
    if restore.is_some_and(|commit| short(commit) != current.commit) {
        return Err(Failure::Build(
            "The installed build does not match the selected commit".into(),
        ));
    }
    // A switch of channel onto the build already installed is no new build.
    if previous.is_some_and(|previous| previous.commit == current.commit && previous.exe == current.exe) {
        return Ok(Updated::Already(current.commit));
    }
    fit_config(reporter, &current.exe);
    Ok(Updated::To(current.commit))
}

fn fit_config(reporter: &Reporter, exe: &Path) {
    let config = paths::config_file();
    match crate::settings::aside::fit(&config, |text| refusal(exe, text)) {
        Ok(keys) if keys.is_empty() => {}
        Ok(keys) => reporter.note(&format!(
            "update: kept in {} for a build that has them: {}",
            crate::settings::aside::file(&config).display(),
            keys.join(", ")
        )),
        Err(failure) => reporter.note(&format!("update: config.toml stays as it was: {failure}")),
    }
}

fn refusal(exe: &Path, text: &str) -> Result<Option<usize>, String> {
    let folder = tempfile::tempdir().map_err(|error| error.to_string())?;
    let file = folder.path().join("config.toml");
    std::fs::write(&file, text).map_err(|error| error.to_string())?;
    let profiles = toml::from_str::<toml::Table>(text)
        .ok()
        .and_then(|table| table.get("profile")?.as_table().map(|profiles| profiles.keys().cloned().collect::<Vec<_>>()))
        .unwrap_or_default();
    let mut profile = "pengvin-probe".to_owned();
    while profiles.contains(&profile) {
        profile.push('_');
    }
    let output = Command::new("timeout")
        .args(["-k", "2", "20"])
        .arg(exe)
        .args(["census", "--config"])
        .arg(&file)
        .args(["--profile", &profile])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .output()
        .map_err(|error| format!("timeout: {error}"))?;
    let said = String::from_utf8_lossy(&output.stderr);
    if said.contains(&format!("no profile {profile}:")) {
        return Ok(None);
    }
    let place = said.split_once("TOML parse error at line ").and_then(|(_, rest)| {
        let (line, rest) = rest.split_once(", column ")?;
        let column: String = rest.chars().take_while(char::is_ascii_digit).collect();
        Some((line.parse().ok()?, column.parse().ok()?))
    });
    place
        .and_then(|(line, column)| offset(text, line, column))
        .map(Some)
        .ok_or_else(|| format!("{} {}", exe.display(), said.lines().last().unwrap_or("said nothing").trim()))
}

fn offset(text: &str, line: usize, column: usize) -> Option<usize> {
    let start = match line.checked_sub(2) {
        None => 0,
        Some(before) => text.match_indices('\n').nth(before)?.0 + 1,
    };
    let mut chars = text.get(start..)?.char_indices().map(|(at, _)| start + at);
    chars.nth(column.checked_sub(1)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_unstable_record_of_this_build_counts_as_unstable() {
        let full = "0123456789abcdef0123456789abcdef01234567";
        let other = "fedcba9876543210fedcba9876543210fedcba98";
        let cases = [
            ("unstable, this build", format!("unstable {full}\n"), Channel::Unstable),
            ("main, this build", format!("main {full}\n"), Channel::Stable),
            ("unstable, an earlier build", format!("unstable {other}\n"), Channel::Stable),
            ("unstable, short commit", "unstable 0123456789ab\n".to_owned(), Channel::Stable),
            ("empty", String::new(), Channel::Stable),
        ];
        for (name, record, expected) in cases {
            assert_eq!(recorded_channel(&record, short(full)), expected, "{name}");
        }
    }

    #[test]
    fn menu_entries_made_in_a_distrobox_enter_it_again() {
        let exe = Path::new("/home/me/.local/share/PengVIn/current/pengvin");
        let distrobox = Distrobox {
            enter: "/usr/bin/distrobox".to_owned(),
            name: "fedora".to_owned(),
        };
        let cases = [
            ("host", None, r#""/home/me/.local/share/PengVIn/current/pengvin""#),
            (
                "distrobox",
                Some(&distrobox),
                r#""/usr/bin/distrobox" enter -n "fedora" -- "/home/me/.local/share/PengVIn/current/pengvin""#,
            ),
        ];
        for (name, distrobox, expected) in cases {
            assert_eq!(launch(exe, distrobox).unwrap(), expected, "{name}");
        }
    }
}
