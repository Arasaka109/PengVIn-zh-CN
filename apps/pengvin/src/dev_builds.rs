use std::io::Write;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};

use crate::run::failure::{At, Failure};
use crate::run::{Reporter, child};
use crate::setup::tool;

/// Where dev builds come from: the one repository pull requests are opened on.
pub const REPOSITORY: &str = "lobomfz/PengVIn";
const REMOTE: &str = "https://github.com/lobomfz/PengVIn.git";
/// More would make a build nobody can tell apart from main.
pub const MAX_PULLS: usize = 16;
/// The GitHub API gives 100 a page; open pull requests past this many pages are found by number.
const MAX_PAGES: usize = 5;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DevBuilds {
    /// Merged onto main in this order.
    #[serde(default)]
    pub pulls: Vec<u32>,
}

impl DevBuilds {
    /// Adds `number` last, once. False when it is there already or the list is full.
    pub fn pick(&mut self, number: u32) -> bool {
        if number == 0 || self.pulls.contains(&number) || self.pulls.len() >= MAX_PULLS {
            return false;
        }
        self.pulls.push(number);
        true
    }

    pub fn drop_pull(&mut self, number: u32) {
        self.pulls.retain(|&picked| picked != number);
    }

    fn refs(&self) -> Vec<String> {
        std::iter::once("refs/heads/main".to_owned())
            .chain(self.pulls.iter().map(|n| format!("refs/pull/{n}/head")))
            .collect()
    }

    /// One line for what a dev build holds: "main + #12, #34".
    pub fn summary(&self) -> String {
        if self.pulls.is_empty() {
            return "main".to_owned();
        }
        let pulls: Vec<String> = self
            .pulls
            .iter()
            .map(|number| format!("#{number}"))
            .collect();
        format!("main + {}", pulls.join(", "))
    }
}

#[derive(Clone)]
pub struct Plan {
    pub main: String,
    pub picks: Vec<(u32, String)>,
}

impl Plan {
    pub fn resolve(selection: &DevBuilds) -> Result<Self, String> {
        let refs = selection.refs();
        let mut query = Command::new("timeout");
        query
            .args(["-k", "3", "25", "git", "ls-remote", "--refs", REMOTE])
            .args(&refs);
        let child = query
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .spawn()
            .map_err(|error| error.to_string())?;
        let _track = child::track(child.id() as i32);
        let output = child
            .wait_with_output()
            .map_err(|error| error.to_string())?;
        if !output.status.success() {
            return Err(format!(
                "Git could not read the selected revisions ({}): {}",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        let list = String::from_utf8_lossy(&output.stdout);
        let revision = |name: &str| {
            list.lines()
                .filter_map(|line| line.split_once('\t'))
                .find(|(_, key)| *key == name)
                .map(|(sha, _)| sha)
                .filter(|sha| sha.len() == 40 && sha.bytes().all(|b| b.is_ascii_hexdigit()))
                .map(str::to_owned)
                .ok_or_else(|| format!("GitHub did not return {name}"))
        };
        let main = revision(&refs[0])?;
        let picks = selection
            .pulls
            .iter()
            .zip(&refs[1..])
            .map(|(&n, name)| Ok((n, revision(name)?)))
            .collect::<Result<_, String>>()?;
        Ok(Self { main, picks })
    }

    pub fn build(self, reporter: &Reporter) -> Result<PathBuf, String> {
        let root = pengvin_core::paths::cache_home().join("previews");
        let io = |e: std::io::Error| format!("{}: {e}", root.display());
        std::fs::create_dir_all(&root).map_err(io)?;
        let temp = tempfile::tempdir_in(&root).map_err(io)?;
        let source = temp.path().join("source");
        let target = temp.path().join("target");
        std::fs::create_dir(&source).map_err(io)?;
        let run = |cmd: &mut Command| {
            if child::stopped() {
                return Err("Cancelled".to_owned());
            }
            tool::shows(cmd.current_dir(&source), reporter)
        };
        let git = |args: &[&str]| run(Command::new("git").args(args));
        git(&["init", "-q"])?;
        git(&["remote", "add", "origin", REMOTE])?;
        git(&["config", "remote.origin.promisor", "true"])?;
        git(&["config", "remote.origin.partialclonefilter", "blob:none"])?;
        let mut fetch = Command::new("git");
        fetch.args([
            "fetch",
            "--filter=blob:none",
            "--no-tags",
            "--no-recurse-submodules",
            "origin",
            &self.main,
        ]);
        fetch.args(self.picks.iter().map(|(_, rev)| rev));
        run(&mut fetch)?;
        git(&["checkout", "--detach", &self.main])?;
        for (number, rev) in &self.picks {
            git(&["merge", "--no-edit", "--no-gpg-sign", rev])
                .map_err(|_| format!("Could not merge #{number}. See the build log."))?;
        }
        let mut build = Command::new("cargo");
        build.args(["build", "--locked", "--profile", "quick", "-p", "pengvin"]);
        // A preview has no source to build mods from later, so it builds the built-in ones a
        // player has switched on now. Kerosene lives in the mods folder, which a preview leaves alone.
        let builtins: Vec<&crate::mod_builds::Spec> = crate::mod_builds::SPECS
            .iter()
            .filter(|spec| spec.built_in && source.join("mods").join(spec.id).join("Cargo.toml").is_file())
            .filter(|spec| crate::install::switched_on(spec))
            .collect();
        for spec in &builtins {
            build.args(["-p", spec.package]);
        }
        run(build.arg("--target-dir").arg(&target))?;
        if child::stopped() {
            return Err("Cancelled".to_owned());
        }
        let inputs = std::iter::once(self.main.as_bytes())
            .chain(self.picks.iter().map(|(_, rev)| rev.as_bytes()))
            .collect::<Vec<_>>();
        let folder = root.join(tool::sha1(&inputs));
        std::fs::create_dir_all(&folder).map_err(io)?;
        std::fs::rename(target.join("quick/pengvin"), folder.join("pengvin")).map_err(io)?;
        for spec in builtins {
            let built = target.join("quick").join(spec.built());
            if built.is_file() {
                let dest = folder.join("mods").join(spec.id);
                std::fs::create_dir_all(&dest).map_err(io)?;
                std::fs::rename(&built, dest.join(spec.built())).map_err(io)?;
                for extra in crate::mod_builds::EXTRAS {
                    let src = source.join("mods").join(spec.id).join(extra);
                    if src.is_file() {
                        std::fs::copy(&src, dest.join(extra)).map_err(io)?;
                    }
                }
            }
        }
        Ok(folder)
    }
}

pub fn file() -> PathBuf {
    pengvin_core::paths::config_home().join("dev-builds.json")
}

pub fn load() -> Result<DevBuilds, Failure> {
    load_from(&file())
}

fn load_from(file: &Path) -> Result<DevBuilds, Failure> {
    match std::fs::read_to_string(file) {
        Ok(text) => {
            let builds: DevBuilds = serde_json::from_str(&text)
                .map_err(|error| Failure::Config(format!("{}: {error}", file.display())))?;
            let mut selected = DevBuilds::default();
            if !builds.pulls.iter().all(|&n| selected.pick(n)) {
                return Err(Failure::Config(format!(
                    "Invalid pull request list in {}",
                    file.display()
                )));
            }
            Ok(selected)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(DevBuilds::default()),
        Err(error) => Err(error).at(file.display()),
    }
}

pub fn save(dev: &DevBuilds) -> Result<(), Failure> {
    save_to(&file(), dev)
}

fn save_to(file: &Path, dev: &DevBuilds) -> Result<(), Failure> {
    let folder = file.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(folder).at(folder.display())?;
    let mut temporary = tempfile::NamedTempFile::new_in(folder).at(folder.display())?;
    let text = serde_json::to_string_pretty(dev).unwrap_or_default();
    writeln!(temporary, "{text}").at(file.display())?;
    temporary
        .persist(file)
        .map_err(|error| error.error)
        .at(file.display())?;
    Ok(())
}

/// An open pull request, as the list shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pull {
    pub number: u32,
    pub title: String,
    pub author: String,
    pub branch: String,
    pub draft: bool,
    /// ISO 8601, as GitHub gives it.
    pub updated: String,
}

#[derive(Deserialize)]
struct Listed {
    number: u32,
    #[serde(default)]
    title: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    updated_at: String,
    user: Option<Login>,
    head: Option<Head>,
}

#[derive(Deserialize)]
struct Login {
    login: String,
}

#[derive(Deserialize)]
struct Head {
    #[serde(rename = "ref")]
    branch: String,
}

/// One page of `GET /repos/{owner}/{name}/pulls`.
fn parse(json: &str) -> Result<Vec<Pull>, String> {
    let listed: Vec<Listed> = serde_json::from_str(json)
        .map_err(|error| format!("unexpected answer from GitHub: {error}"))?;
    Ok(listed
        .into_iter()
        .map(|pull| Pull {
            number: pull.number,
            title: pull.title.trim().to_owned(),
            author: pull.user.map(|user| user.login).unwrap_or_default(),
            branch: pull.head.map(|head| head.branch).unwrap_or_default(),
            draft: pull.draft,
            updated: pull.updated_at,
        })
        .collect())
}

/// A GitHub token, which the private repository needs: the GitHub CLI's sign-in.
fn token() -> Option<String> {
    let output = Command::new("gh")
        .args(["auth", "token"])
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let token = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    (output.status.success() && !token.is_empty()).then_some(token)
}

/// The open pull requests, newest first, through the GitHub API with curl.
pub fn open_pulls() -> Result<Vec<Pull>, Failure> {
    let repository = REPOSITORY;
    let token = token();
    let mut pulls = Vec::new();
    for page in 1..=MAX_PAGES {
        let url = format!(
            "https://api.github.com/repos/{repository}/pulls?state=open&sort=created&direction=desc&per_page=100&page={page}"
        );
        let mut curl = Command::new("curl");
        curl.args([
            "-q",
            "--silent",
            "--show-error",
            "--max-time",
            "20",
            "--write-out",
            "\n%{http_code}",
        ])
        .args([
            "--header",
            "Accept: application/vnd.github+json",
            "--header",
            "X-GitHub-Api-Version: 2022-11-28",
        ])
        .args(["--user-agent", "PengVIn"])
        // The token goes in on stdin, where other users' process lists do not show it.
        .args(["--header", "@-"])
        .arg(url)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
        let mut child = curl
            .spawn()
            .map_err(|error| Failure::Requirement(format!("curl: {error}")))?;
        if let Some(mut stdin) = child.stdin.take()
            && let Some(token) = &token
        {
            let _ = writeln!(stdin, "Authorization: Bearer {token}");
        }
        let output = child
            .wait_with_output()
            .map_err(|error| Failure::Fetch(format!("curl: {error}")))?;
        let text = String::from_utf8_lossy(&output.stdout);
        let (body, code) = text.rsplit_once('\n').unwrap_or(("", &text));
        if !output.status.success() {
            let why = String::from_utf8_lossy(&output.stderr).trim().to_owned();
            return Err(Failure::Fetch(format!(
                "GitHub: {}",
                if why.is_empty() {
                    format!("curl {}", output.status)
                } else {
                    why
                }
            )));
        }
        match code.trim() {
            "200" => {}
            "404" | "401" if token.is_none() => {
                return Err(Failure::Fetch(format!(
                    "GitHub does not show {repository} without signing in: sign in with `gh auth login`"
                )));
            }
            "404" => {
                return Err(Failure::Fetch(format!(
                    "GitHub has no repository {repository} that this sign-in can see"
                )));
            }
            "403" | "429" => return Err(Failure::Fetch(
                "GitHub's request limit is reached for now: sign in with `gh auth login`, or try again later"
                    .into(),
            )),
            code => return Err(Failure::Fetch(format!("GitHub answered HTTP {code}"))),
        }
        let listed = parse(body).map_err(Failure::Fetch)?;
        let last = listed.len() < 100;
        pulls.extend(listed);
        if last {
            break;
        }
    }
    Ok(pulls)
}

/// The pull requests a search names: every word in the number, title, author or branch, any case. "#123" and "123"
/// both find number 123.
pub fn matching<'a>(pulls: &'a [Pull], query: &str) -> Vec<&'a Pull> {
    let words: Vec<String> = query
        .split_whitespace()
        .map(|word| word.trim_start_matches('#').to_lowercase())
        .filter(|word| !word.is_empty())
        .collect();
    pulls
        .iter()
        .filter(|pull| {
            let number = pull.number.to_string();
            let text = format!("{} {} {}", pull.title, pull.author, pull.branch).to_lowercase();
            words
                .iter()
                .all(|word| number.starts_with(word.as_str()) || text.contains(word.as_str()))
        })
        .collect()
}

/// The number a search holds when it is one number alone, so one not among the open pull requests can still be picked.
pub fn number_in(query: &str) -> Option<u32> {
    query
        .trim()
        .trim_start_matches('#')
        .parse()
        .ok()
        .filter(|&number| number > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pull(number: u32, title: &str, author: &str, branch: &str) -> Pull {
        Pull {
            number,
            title: title.into(),
            author: author.into(),
            branch: branch.into(),
            draft: false,
            updated: String::new(),
        }
    }

    #[test]
    fn a_page_from_github_reads_number_title_author_branch_and_draft() {
        let json = r#"[
            {"number": 2239, "title": " mod menu: noclip ", "draft": true, "updated_at": "2026-12-12T01:54:31Z",
             "user": {"login": "kroeeee-eeee"}, "head": {"ref": "rdna3/mod-menu", "sha": "315de54"}},
            {"number": 7, "title": "ghost", "user": null, "head": null}
        ]"#;
        let pulls = parse(json).unwrap();
        assert_eq!(
            pulls[0],
            Pull {
                number: 2239,
                title: "mod menu: noclip".into(),
                author: "kroeeee-eeee".into(),
                branch: "rdna3/mod-menu".into(),
                draft: true,
                updated: "2026-12-12T01:54:31Z".into()
            }
        );
        assert_eq!(
            (
                pulls[1].author.as_str(),
                pulls[1].branch.as_str(),
                pulls[1].draft
            ),
            ("", "", false),
            "a deleted account and fork"
        );
        assert!(
            parse(r#"{"message": "API rate limit exceeded"}"#).is_err(),
            "an error object is no list"
        );
    }

    #[test]
    fn a_search_needs_every_word_in_the_number_title_author_or_branch() {
        let pulls = [
            pull(2239, "Mod menu: noclip", "kroeeee", "rdna3/mod-menu"),
            pull(2182, "Shader cache", "owlw", "perf/cache"),
            pull(22, "Menu fix", "owlw", "fix"),
        ];
        let numbers = |query| {
            matching(&pulls, query)
                .iter()
                .map(|pull| pull.number)
                .collect::<Vec<_>>()
        };
        let cases: [(&str, &[u32]); 7] = [
            ("", &[2239, 2182, 22]),
            ("#2239", &[2239]),
            ("22", &[2239, 22]),
            ("MENU", &[2239, 22]),
            ("menu owlw", &[22]),
            ("rdna3", &[2239]),
            ("vulkan", &[]),
        ];
        for (query, want) in cases {
            assert_eq!(numbers(query), want, "query {query:?}");
        }
    }

    #[test]
    fn picks_keep_their_order_once_each_up_to_the_limit() {
        let mut dev = DevBuilds::default();
        assert!(dev.pick(2239) && dev.pick(2182));
        assert!(!dev.pick(2239), "twice");
        assert!(!dev.pick(0));
        assert_eq!(dev.summary(), "main + #2239, #2182");
        dev.drop_pull(2239);
        assert_eq!(dev.pulls, [2182]);
        for number in 1..100 {
            dev.pick(number);
        }
        assert_eq!(dev.pulls.len(), MAX_PULLS);
    }

    #[test]
    fn a_preview_checks_main_then_the_picked_heads_in_merge_order() {
        let dev = DevBuilds {
            pulls: vec![2239, 12],
        };
        assert_eq!(
            dev.refs(),
            [
                "refs/heads/main",
                "refs/pull/2239/head",
                "refs/pull/12/head"
            ]
        );
        assert_eq!(DevBuilds::default().refs(), ["refs/heads/main"]);
    }

    #[test]
    fn the_choice_survives_a_save_and_a_missing_file_is_off() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("dev-builds.json");
        assert_eq!(load_from(&file).unwrap(), DevBuilds::default());
        let dev = DevBuilds { pulls: vec![5, 3] };
        save_to(&file, &dev).unwrap();
        assert_eq!(load_from(&file).unwrap(), dev);
        std::fs::write(&file, r#"{"enabled": true}"#).unwrap();
        assert!(
            load_from(&file).unwrap().pulls.is_empty(),
            "a file without picks"
        );
    }

    #[test]
    fn a_number_alone_is_a_pull_request_to_pick() {
        let cases = [
            ("2239", Some(2239)),
            (" #12 ", Some(12)),
            ("0", None),
            ("menu", None),
            ("12 34", None),
            ("", None),
        ];
        for (query, want) in cases {
            assert_eq!(number_in(query), want, "{query:?}");
        }
    }
}
