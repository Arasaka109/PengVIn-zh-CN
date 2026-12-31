//! `--benchmark-mod`: a benchmark a mod brings, run from start to close without anybody at the PC.
//!
//! The mod registers two console commands. `benchmark-run` is called once, before the title's first
//! instruction, so the mod can prepare the title and start its benchmark when the world is there.
//! `benchmark-status` replies `off`, `running` or `ended CODE`, and the run exits with that code.
//! A third one, `benchmark-results`, is optional: once the benchmark ended it replies a JSON list of
//! [`Score`], which the launcher's Benchmarks page lists.
//! The title's saves are a temporary folder with the shared benchmark save, or empty when this
//! computer does not have it, so the mod may change the world as it likes.

use std::fmt;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use pengvin_linux::thread::{self, Class};
use pengvin_runtime::mods::{ModStatus, discover_packages};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::channel::Message;
use super::child::Exit;
use super::console;
use super::failure::{At, Failure};
use super::session::Asked;
use crate::settings::{Flag, Precompile, Settings, SettingsLayer};

/// The title closed before the benchmark ended, as `--bench` has it.
const UNFINISHED: u8 = 15;
const LOOK: Duration = Duration::from_secs(1);
/// While it loads, the title can show a player for a moment and go back to its menu.
const SETTLED: Duration = Duration::from_secs(5);
const WORLD_LIMIT: Duration = Duration::from_secs(300);
const SILENCE_LIMIT: Duration = Duration::from_secs(120);

static ASKED: OnceLock<String> = OnceLock::new();
static DISPLAY: OnceLock<Display> = OnceLock::new();

/// One result of a mod's benchmark, as `benchmark-results` replies it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Score {
    /// The route or scene it ran.
    pub name: String,
    pub average_fps: Option<f64>,
    pub low_1_percent_fps: Option<f64>,
    /// The mod stands by the figures.
    pub valid: bool,
    /// Its page for the player, relative to the mod's data folder.
    #[serde(default)]
    pub report: Option<String>,
}

/// What the title really ran with.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Display {
    pub output: [u32; 2],
    pub upscaler: String,
    pub frame_generation: bool,
}

/// A run's scores as they are kept in [`folder`], one file a run.
#[derive(Serialize, Deserialize)]
pub struct Kept {
    pub display: Option<Display>,
    /// Runs are compared only when these are equal.
    pub settings: serde_json::Value,
    pub results: Vec<Score>,
}

/// Where the scores of the mod `id` are kept, beside PengVIn's own benchmark reports.
pub fn folder(id: &str) -> PathBuf {
    pengvin_core::paths::data_home().join("benchmarks").join("mods").join(id)
}

/// In the title's process, once the patches told what it runs with.
pub fn shows(display: Display) {
    let _ = DISPLAY.set(display);
}

/// Keeps the scores of `run`, if the mod gave any.
pub(super) fn keep(id: &str, run: &str, said: &[Message], settings: serde_json::Value) -> Result<(), Failure> {
    let ended = said.iter().find_map(|message| match message {
        Message::ModBenchmarkEnded { results, display, .. } if !results.is_empty() => Some((results, display)),
        _ => None,
    });
    let Some((results, display)) = ended else { return Ok(()) };
    let kept = json!({ "display": display, "settings": settings, "results": results });
    let folder = folder(id);
    std::fs::create_dir_all(&folder).at(folder.display())?;
    let file = folder.join(format!("{run}.json"));
    std::fs::write(&file, format!("{kept:#}\n")).at(file.display())
}

/// Sets `asked` up for the benchmark of the mod `id`, or refuses before anything compiles.
pub(super) fn set_up(asked: &mut Asked, id: &str) -> Result<(), Failure> {
    // First, so that --set and the rest still change what it sets.
    asked.flags.insert(0, flag(id));
    check(&asked.resolve()?.settings, id)
}

fn flag(id: &str) -> Flag {
    let mut layer = SettingsLayer::default();
    layer.audio.mute = Some(true);
    layer.title.skip_press_play = Some(true);
    layer.run.precompile = Some(Precompile::All);
    Flag::new(format!("--benchmark-mod {id}"), layer)
}

/// The mod must load at the start.
fn check(settings: &Settings, id: &str) -> Result<(), Failure> {
    let found = settings
        .title
        .mods
        .as_deref()
        .and_then(|root| discover_packages(root).all.into_iter().find(|found| found.id == id));
    match found.map(|found| found.status) {
        Some(ModStatus::Active) => Ok(()),
        Some(ModStatus::Disabled) => Err(Failure::Config(format!("The mod {id} is off. Turn it on first."))),
        Some(ModStatus::Failed(why)) => Err(Failure::Config(format!("The mod {id} cannot load: {why}"))),
        None => Err(Failure::Config(format!("There is no mod {id} in the mods folder."))),
    }
}

/// In the title's process, before it starts.
pub fn install(id: String) {
    let _ = ASKED.set(id);
}

pub(super) fn asked() -> bool {
    ASKED.get().is_some()
}

/// Before the title's first instruction. A mod that refuses keeps the title from starting.
pub(super) fn start() -> anyhow::Result<()> {
    let Some(id) = ASKED.get() else { return Ok(()) };
    if let Err(error) = console::run_now(&format!("mod.{id}.benchmark-run")) {
        let why = match error.code.as_str() {
            "unknown_command" => format!("{id} has no automatic benchmark"),
            _ => error.message,
        };
        tell(&Message::ModBenchmarkLost { why: why.clone() });
        anyhow::bail!("{why}");
    }
    thread::spawn(Class::Background, "mod benchmark", 0, move || {
        tell(&match follow(id) {
            Ok(code) => Message::ModBenchmarkEnded { code, results: results(id), display: DISPLAY.get().cloned() },
            Err(why) => Message::ModBenchmarkLost { why },
        });
        pengvin_win32::psm::end_title("the mod's benchmark ended");
    })?;
    Ok(())
}

fn tell(message: &Message) {
    tracing::info!(?message, "mod benchmark: over");
    if let Some(channel) = crate::CHANNEL.get() {
        channel.send(message);
    }
}

/// From its own thread. The title's thread answers.
fn follow(id: &str) -> Result<u8, String> {
    wait_for_world()?;
    let mut answered = Instant::now();
    loop {
        std::thread::sleep(LOOK);
        match console::ask(&format!("mod.{id}.benchmark-status")) {
            Ok(status) => {
                answered = Instant::now();
                if let Some(code) = ended(&status)? {
                    return Ok(code);
                }
            }
            Err(error) if error.code != "timeout" => return Err(error.message),
            Err(_) if answered.elapsed() >= SILENCE_LIMIT => return Err("the title stopped answering".into()),
            Err(_) => {}
        }
    }
}

fn results(id: &str) -> Vec<Score> {
    let command = format!("mod.{id}.benchmark-results");
    let why = match console::ask(&command) {
        Ok(text) => match serde_json::from_str(&text) {
            Ok(results) => return results,
            Err(error) => error.to_string(),
        },
        // The mod shows its results itself.
        Err(error) if error.code == "unknown_command" => return Vec::new(),
        Err(error) => error.message,
    };
    tracing::warn!(%why, command, "mod benchmark: no results");
    Vec::new()
}

fn wait_for_world() -> Result<(), String> {
    let began = Instant::now();
    let mut since = None;
    loop {
        if !pengvin_runtime::script_hook::player_exists() {
            since = None;
        } else if since.get_or_insert_with(Instant::now).elapsed() >= SETTLED {
            return Ok(());
        }
        if began.elapsed() >= WORLD_LIMIT {
            return Err(format!("the world did not load in {} minutes", WORLD_LIMIT.as_secs() / 60));
        }
        std::thread::sleep(LOOK);
    }
}

/// The code of `ended CODE`, nothing while it runs.
fn ended(status: &str) -> Result<Option<u8>, String> {
    if status == "running" {
        return Ok(None);
    }
    status
        .strip_prefix("ended ")
        .and_then(|code| code.parse().ok())
        .map(Some)
        .ok_or_else(|| format!("the benchmark replied {status:?}"))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "result", rename_all = "snake_case")]
enum Verdict {
    Ended { code: u8 },
    Lost { why: String },
    Unfinished,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ModBenchmarked {
    #[serde(rename = "mod")]
    id: String,
    #[serde(flatten)]
    verdict: Verdict,
}

impl ModBenchmarked {
    pub(super) fn new(id: &str, said: &[Message]) -> Self {
        let verdict = said
            .iter()
            .find_map(|message| match message {
                Message::ModBenchmarkEnded { code, .. } => Some(Verdict::Ended { code: *code }),
                Message::ModBenchmarkLost { why } => Some(Verdict::Lost { why: why.clone() }),
                _ => None,
            })
            .unwrap_or(Verdict::Unfinished);
        Self { id: id.to_owned(), verdict }
    }

    /// Why there is no result, when there is none.
    pub(crate) fn trouble(&self) -> Option<String> {
        match &self.verdict {
            Verdict::Ended { code: 0 } => None,
            Verdict::Lost { why } => Some(why.clone()),
            verdict => Some(verdict.to_string()),
        }
    }

    /// The title's own exit unless it closed cleanly, then the benchmark's.
    pub(super) fn exit(&self, title: Exit) -> ExitCode {
        match self.verdict {
            _ if title != Exit::Code(0) => title.into(),
            Verdict::Ended { code } => ExitCode::from(code),
            Verdict::Lost { .. } | Verdict::Unfinished => ExitCode::from(UNFINISHED),
        }
    }
}

impl fmt::Display for Verdict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Ended { code: 0 } => f.write_str("done"),
            Self::Ended { code } => write!(f, "ended with code {code}"),
            Self::Lost { why } => write!(f, "lost: {why}"),
            Self::Unfinished => f.write_str("the title closed before the benchmark ended"),
        }
    }
}

impl fmt::Display for ModBenchmarked {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "benchmark {}: {}", self.id, self.verdict)
    }
}
