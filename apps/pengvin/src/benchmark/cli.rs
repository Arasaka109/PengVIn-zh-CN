use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use clap::Parser as _;
use pengvin_runtime::flight_check;
use serde::Serialize;

use super::{
    Event, EventKind, Evidence, FlushOutcome, MonotonicNs, Report, RunId, RunOutcome,
    SCHEMA_VERSION, Segment, export, stats,
};
use crate::run;
use crate::run::channel::Message;
use crate::run::child::{self, Exit, Ran, Stop, Supervision};
use crate::run::failure::{At, Failure};
use crate::run::precompile::{self, Passed};
use crate::run::report::{Event as Lifecycle, Phase as LifecyclePhase, Reporter, Stage as LifecycleStage};
use crate::run::session::{
    ResultsPresentation, RouteSelection, Session, Setup, export_directory, valid_run_id,
};
use crate::settings::{Flag, Precompile, Settings, SettingsLayer};

const DEFAULT_STARTUP: u32 = 180;

use pengvin_core::measurement::{self, Task};

#[cfg(feature = "launcher")]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Mode {
    #[default]
    Performance,
    Record {
        images: bool,
    },
    Tuning {
        full: bool,
        automatic: bool,
    },
}

#[derive(clap::Parser)]
pub(crate) struct Cli {
    #[arg(skip)]
    task: Option<Task>,
    #[cfg(feature = "launcher")]
    #[arg(skip)]
    pub(crate) mode: Mode,
    #[command(flatten)]
    config: run::Config,
    /// Run an authored camera route instead of the embedded one.
    #[arg(long, value_name = "FILE")]
    pub(super) route: Option<PathBuf>,
    /// Which shaders compile before the title starts.
    #[arg(long, value_enum)]
    precompile: Option<Precompile>,
    /// Write the shareable JSON export to this path.
    #[arg(long, value_name = "FILE")]
    export: Option<PathBuf>,
    /// Keep frame generation enabled during the benchmark (diagnostic run; records both base and shown/paced FPS).
    #[arg(long)]
    pub(super) allow_fg: bool,
    /// Capture real FG inputs (color, depth, motion vectors, camera) to a `.pvfg` file during the measured segment for deterministic `fg-replay`.
    #[arg(long, value_name = "FILE")]
    capture_fg: Option<PathBuf>,
    /// Number of real frames to capture when `--capture-fg` is set.
    #[arg(long, default_value_t = 120)]
    capture_fg_frames: u32,
    /// Number of measured frames to skip before `--capture-fg` starts recording.
    #[arg(long, default_value_t = 60)]
    capture_fg_skip: u32,
    /// Capture pre-upscale HDR inputs and reference output to a `.pvup` file during the measured segment for deterministic `upscaler-replay`.
    #[arg(long, value_name = "FILE")]
    capture_upscaler: Option<PathBuf>,
    /// Number of frames to capture when `--capture-upscaler` is set.
    #[arg(long, default_value_t = 60)]
    capture_upscaler_frames: u32,
    /// Number of measured frames to skip before `--capture-upscaler` starts recording.
    #[arg(long, default_value_t = 60)]
    capture_upscaler_skip: u32,
    /// Show the full-screen results after the run and exit after 60 s idle.
    #[arg(long)]
    results: bool,
    /// Emit benchmark lifecycle and evidence events as JSON lines.
    #[arg(long, global = true)]
    json: bool,
    /// Seconds to wait for the title to enter the route warmup.
    #[arg(long, default_value_t = DEFAULT_STARTUP, value_parser = clap::value_parser!(u32).range(1..))]
    startup_timeout: u32,
    /// Maximum seconds for each attempt after the title starts, including warmup and cooldown.
    #[arg(long, default_value_t = 900, value_parser = clap::value_parser!(u32).range(1..))]
    timeout: u32,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(clap::Subcommand)]
enum Command {
    /// Check the embedded route offline, or inspect a supplied route and its geometry.
    CheckRoute {
        route: Option<PathBuf>,
        /// The offline geometry evidence for this route.
        #[arg(long, requires = "route")]
        geometry: Option<PathBuf>,
    },
    /// Export the report for a specific completed attempt.
    Export {
        run_id: String,
        destination: PathBuf,
    },
    /// Run a deterministic matrix of upscalers, qualities, and frame generation modes.
    Matrix(super::matrix::MatrixArgs),
}

static INSTRUMENTS: std::sync::OnceLock<(bool, measurement::Instruments)> =
    std::sync::OnceLock::new();

pub(crate) fn instruments(step: bool) -> Option<measurement::Instruments> {
    let (prepare, selected) = INSTRUMENTS.get()?;
    (step == *prepare).then(|| selected.clone())
}

pub(crate) fn configuration(settings: &Settings, decided: &crate::settings::Decided) {
    if INSTRUMENTS.get().is_some_and(|(_, i)| i.configuration) {
        run::emit(measurement::Event::Readings {
            data: measurement::Readings {
                configuration: crate::settings::measurement::applied(settings, decided),
                ..Default::default()
            },
        });
    }
}

pub(crate) fn measure(path: PathBuf) -> anyhow::Result<ExitCode> {
    let request: measurement::Request = serde_json::from_reader(File::open(path)?.take(65536))?;
    anyhow::ensure!(
        request.version == measurement::VERSION,
        "unsupported measurement schema"
    );
    println!(
        "{}",
        serde_json::to_string(&measurement::Header {
            version: measurement::VERSION,
            revision: crate::revision::COMMIT.into()
        })?
    );
    if let Some(inputs) = request.instruments {
        let step = matches!(request.task, Task::Prepare | Task::Probe { .. });
        let _ = INSTRUMENTS.set((step, inputs));
    }
    let precompile = if INSTRUMENTS.get().is_some_and(|(_, i)| i.precompile_off) {
        Precompile::Off
    } else if request.first {
        Precompile::First
    } else {
        Precompile::All
    };
    match request.task {
        Task::Gameplay {
            route,
            diagnostics,
            gpu,
            shaders,
        } => run::measure(route, precompile, diagnostics, gpu, shaders),
        task => run(Cli {
            task: Some(task),
            config: run::Config::measurement(),
            precompile: Some(precompile),
            export: Some("/out/report.json".into()),
            json: true,
            startup_timeout: 900,
            ..Cli::try_parse_from(["pengvin benchmark"])?
        }),
    }
}

pub(crate) fn run(cli: Cli) -> anyhow::Result<ExitCode> {
    let reporter = Reporter::new(cli.json);
    run_with(cli, &reporter)
}

/// The benchmark `pengvin gui` starts: the checkout's own benchmark, on the profile the window shows.
pub(crate) fn from_gui(config: Option<&std::path::Path>, profile: Option<&str>) -> Result<Cli, String> {
    let mut args = vec!["pengvin benchmark".to_owned()];
    if let Some(config) = config {
        args.push(format!("--config={}", config.display()));
    }
    if let Some(profile) = profile {
        args.push(format!("--profile={profile}"));
    }
    Cli::try_parse_from(args).map_err(|error| error.to_string())
}

/// Runs a benchmark whose events go to `reporter` instead of the terminal, as the window wants them.
pub(crate) fn run_with(cli: Cli, reporter: &Reporter) -> anyhow::Result<ExitCode> {
    let result = match &cli.command {
        Some(Command::CheckRoute { route, geometry }) => {
            let (passes, bytes) = route_report(route.as_deref(), geometry.as_deref())?;
            std::io::Write::write_all(&mut std::io::stdout().lock(), &bytes)?;
            return Ok(if passes {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            });
        }
        Some(Command::Export {
            run_id,
            destination,
        }) => export_run(&cli, run_id, destination),
        Some(Command::Matrix(args)) => {
            super::matrix::run(args)?;
            return Ok(ExitCode::SUCCESS);
        }
        None => launch(&cli, reporter, None),
    };
    Ok(result.unwrap_or_else(|failure| run::refused(reporter, &[failure])))
}

fn route_report(route: Option<&Path>, geometry: Option<&Path>) -> anyhow::Result<(bool, Vec<u8>)> {
    let (passes, mut bytes) = if let Some(route) = route {
        let report = flight_check::check_route(route, geometry)?;
        (report.passes(), serde_json::to_vec(&report)?)
    } else {
        let report = flight_check::check_builtin_route()?;
        (report.passes(), serde_json::to_vec(&report)?)
    };
    bytes.push(b'\n');
    Ok((passes, bytes))
}

pub(super) fn launch(
    cli: &Cli,
    reporter: &Reporter,
    trial: Option<&super::tuning::Trial>,
) -> Result<ExitCode, Failure> {
    let manual = cli.route.as_ref().map(pengvin_core::paths::Place::new);
    let route = manual.as_deref().map_or(RouteSelection::BuiltIn, RouteSelection::Manual);
    let mut asked = cli.config.asked(None, cli.precompile)?;
    let mut layer = SettingsLayer::default();
    let session_id = new_run_id()?.0;
    #[cfg(feature = "launcher")]
    if let Mode::Record { images } = cli.mode {
        let dir = crate::frame_work::folder(&format!("{session_id}-1"));
        layer.dev.frame_work = Some(Some(pengvin_core::paths::Place::new(dir)));
        layer.dev.frame_work_at = Some(Some(crate::frame_work::rush_hour()));
        layer.dev.frame_work_images = Some(images);
    }
    if let Some(trial) = trial {
        asked.flags.push(run::gpu_flag(trial.gpu)?);
        for (key, value) in trial.changes {
            asked.flags.push(Flag::set(&format!("{key}={value}"))?);
        }
        layer.dev.script.benchmark_session = Some(Some(pengvin_core::paths::Place::new(
            trial.dir.path().join("session.json"),
        )));
    }
    if manual.is_none() || trial.is_some() {
        if cli.task.is_none() {
            layer.display.frame_interval = Some(pengvin_game::frame_rate::Interval::Ms(0.));
        }
        layer.title.mods = Some(None);
    }
    let keep_fg = cli.allow_fg || cli.capture_fg.is_some();
    layer.dev.benchmark_allow_fg = Some(keep_fg);
    if !keep_fg {
        layer.display.frame_generation = Some(crate::settings::FrameGeneration::Off);
    }
    if let Some(capture_path) = &cli.capture_fg {
        layer.dev.fg_capture = Some(Some(pengvin_core::paths::Place::new(capture_path)));
        layer.dev.fg_capture_frames = Some(cli.capture_fg_frames);
        layer.dev.fg_capture_skip = Some(cli.capture_fg_skip);
        layer.dev.fg_capture_on_measured = Some(true);
    }
    if let Some(capture_path) = &cli.capture_upscaler {
        layer.dev.upscaler_capture = Some(Some(pengvin_core::paths::Place::new(capture_path)));
        layer.dev.upscaler_capture_frames = Some(cli.capture_upscaler_frames);
        layer.dev.upscaler_capture_skip = Some(cli.capture_upscaler_skip);
        layer.dev.upscaler_capture_on_measured = Some(true);
    }
    let diagnostics = matches!(cli.task, Some(Task::Measure { diagnostics: true }));
    let measuring = matches!(cli.task, Some(Task::Measure { .. }));
    let preparing = matches!(cli.task, Some(Task::Prepare));
    if diagnostics
        || INSTRUMENTS
            .get()
            .is_some_and(|(step, i)| !*step && !i.metrics.is_empty())
    {
        layer.run.performance_history = Some(true);
    }
    if trial.is_none() && !INSTRUMENTS.get().is_some_and(|(_, i)| i.configuration) {
        layer.display.depth_of_field = Some(true);
    }
    layer.dev.script.benchmark_flight =
        Some(Some(manual.clone().unwrap_or_else(|| {
            pengvin_core::paths::Place::new("embedded-benchmark-route")
        })));
    asked.flags.push(Flag::new(
        if manual.is_some() {
            "--route"
        } else {
            "benchmark"
        },
        layer,
    ));
    let opened = if cli.task.is_some() {
        Session::measurement(&asked)
    } else {
        let setup = if trial.is_some() {
            Setup::Tuning
        } else {
            Setup::Benchmark(reporter)
        };
        Session::open(&asked, "pengvin benchmark", setup)
    };
    let session = match opened {
        Ok(session) => session,
        Err(mut failures) if trial.is_some() && !failures.is_empty() => {
            return Err(failures.remove(0));
        }
        Err(failures) => return Ok(run::refused(reporter, &failures)),
    };
    configuration(&session.plan.settings, &session.plan.decided);
    let mut steps = session.plan.steps();
    if preparing {
        steps.memory_mib = session.plan.compile_memory_max_mib;
    }
    if let Some(Task::Probe { compute }) = &cli.task {
        let spec = precompile::step_spec(
            &steps,
            Some(format!("pengvin-probe-{}", std::process::id())),
            precompile::Work::Probe { compute: *compute },
        );
        if let Some(ran) = child::run(&spec, reporter, None)? {
            for message in ran.said {
                if let Message::Probed { hash, micros, peak_ram, cached } = message {
                    run::emit(measurement::Event::Probe { hash, micros, peak_ram, cached });
                    return Ok(ran.exit.into());
                }
            }
        }
        return Ok(ExitCode::FAILURE);
    }
    let wanted = steps.settings.run.precompile;
    if matches!(cli.task, Some(Task::Identify)) {
        run::emit(measurement::Event::ShaderKey { digest: steps.stamp.digest });
        return Ok(ExitCode::SUCCESS);
    }
    if measuring
        && wanted != Precompile::Off
        && !precompile::ready(&steps, wanted)
    {
        return Err(Failure::Config("Shader preparation is out of date.".into()));
    }
    let logs = &session.plan.settings.paths.logs;
    let log_path = logs.join(format!("{session_id}.log"));
    let log = File::options()
        .write(true)
        .create_new(true)
        .open(&log_path)
        .at(log_path.display())?;
    reporter.event(Lifecycle::SessionStarted {
        session_id: session_id.clone(),
        profile: session.resolved.profile.clone(),
        log: log_path.clone(),
    });
    reporter.log_build(&log);
    for note in &session.plan.notes {
        reporter.note(note.message());
    }
    let unit = format!("pengvin-shaders-{}", std::process::id());
    let reused = preparing && precompile::ready(&steps, wanted);
    let passed = if measuring || reused {
        Ok(Passed::Done)
    } else {
        precompile::pass(&steps, wanted, Some(&unit), reporter, Some(&log), !preparing)
    };
    if preparing {
        let done = passed? == Passed::Done;
        let mut usage = std::mem::MaybeUninit::<libc::rusage>::uninit();
        let peak = if unsafe { libc::getrusage(libc::RUSAGE_CHILDREN, usage.as_mut_ptr()) } == 0 {
            (unsafe { usage.assume_init() }.ru_maxrss as u64).saturating_mul(1024)
        } else {
            0
        };
        run::emit(measurement::Event::Prepared {
            ready: done && (wanted == Precompile::Off || precompile::ready(&steps, wanted)),
            reused, peak_ram: peak,
        });
        return Ok(if done { ExitCode::SUCCESS } else { ExitCode::FAILURE });
    }
    let mut host = session.arm(session_id, route, cli.export.as_deref(), reporter)?;
    if let Some(trial) = trial {
        host.isolate(trial.dir.path());
    }
    host.stream_samples = measuring;
    host.set_presentation(if cli.results {
        ResultsPresentation::Screen
    } else {
        ResultsPresentation::Silent
    });
    let (ran, before_title) = match passed {
        Ok(Passed::Done) => {
            let mut title = run::title_spec(&session.plan, &session.resolved, &[], None);
            let _saves = ((manual.is_none() || trial.is_some()) && cli.task.is_none())
                .then(|| run::benchmark_profile(&session.plan, &mut title.handoff))
                .transpose()?;
            title.handoff.allocations = diagnostics;
            title.handoff.measurement = host.stream_samples;
            host.wire(&mut title);
            if cli.startup_timeout > DEFAULT_STARTUP && let Some(benchmark) = &mut title.handoff.benchmark {
                benchmark.boot_limit = Some(Duration::from_secs(u64::from(cli.startup_timeout.min(cli.timeout))));
            }
            reporter.event(Lifecycle::Phase {
                phase: LifecyclePhase::Title,
                state: LifecycleStage::Started,
                code: None,
            });
            let started = now_ns();
            let stop = || {
                // One snapshot: the phase and both clocks describe the same attempt.
                let times = host.stop_times(started, now_ns());
                deadline(
                    child::stopped(),
                    times.attempt,
                    times.startup,
                    times.phase,
                    cli.startup_timeout,
                    cli.timeout,
                )
            };
            let ran = child::supervised(
                &title,
                reporter,
                Some(&log),
                Supervision {
                    heard: &|message, lost| {
                        if diagnostics && let Message::Performance { batch } = message {
                            run::emit(measurement::Event::Samples { batch });
                        } else {
                            if let Some(trial) = trial {
                                trial.observe(message);
                            }
                            host.heard(message, lost);
                        }
                    },
                    stop: &stop,
                },
            );
            (ran, None)
        }
        Ok(Passed::Interrupted) => (Ok(None), Some(Status::Cancelled)),
        Ok(Passed::Failed) => (Ok(None), Some(Status::PrecompileFailed)),
        Err(failure) => {
            reporter.note(failure.message());
            (Ok(None), Some(Status::PrecompileFailed))
        }
    };
    let (code, status) = host
        .finish(&ran, true, before_title)
        .unwrap_or((1, Status::IncompleteEvidence));
    if let Some(trial) = trial {
        trial.ended(status, ran.as_ref().ok().and_then(Option::as_ref));
    }
    if before_title.is_none() {
        reporter.event(Lifecycle::Phase {
            phase: LifecyclePhase::Title,
            state: LifecycleStage::Finished,
            code: ran
                .as_ref()
                .ok()
                .and_then(Option::as_ref)
                .map(|ran| ran.exit.code()),
        });
    }
    if let Err(failure) = ran {
        reporter.note(failure.message());
    }
    log.sync_all().at(log_path.display())?;
    Ok(ExitCode::from(code))
}

pub(crate) fn new_run_id() -> Result<RunId, Failure> {
    let mut bytes = [0; 16];
    File::open("/dev/urandom")
        .and_then(|mut file| file.read_exact(&mut bytes))
        .at("benchmark run ID")?;
    Ok(RunId(format!("{:032x}", u128::from_be_bytes(bytes))))
}

fn export_run(cli: &Cli, run_id: &str, destination: &Path) -> Result<ExitCode, Failure> {
    if valid_run_id(run_id) {
        export::copy_saved(
            &export_directory().join(pengvin_core::measurement::benchmark::export_name(run_id)),
            run_id,
            destination,
        )
        .map_err(tool_failure)?;
    } else {
        let resolved = cli.config.asked(None, None)?.resolve()?;
        export_record(&resolved.settings.paths.logs, run_id, destination)?;
    }
    Ok(ExitCode::SUCCESS)
}

fn export_record(logs: &Path, run_id: &str, destination: &Path) -> Result<(), Failure> {
    if run_id.len() != 32
        || !run_id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(Failure::Config(
            "expected a 32-digit hexadecimal benchmark run ID".into(),
        ));
    }
    let path = logs.join(format!("{run_id}.benchmark.json"));
    let file = File::open(&path).at(path.display())?;
    let report: Report = serde_json::from_reader(file).map_err(tool_failure)?;
    if report.evidence.run_id.0 != run_id {
        return Err(Failure::Tool(
            "benchmark report does not match the requested run ID".into(),
        ));
    }
    export::write(&report, destination).map_err(tool_failure)
}

fn deadline(
    cancelled: bool,
    attempt_elapsed: Duration,
    startup_elapsed: Duration,
    phase: Option<Segment>,
    startup: u32,
    limit: u32,
) -> Option<Stop> {
    if cancelled {
        return Some(Stop::Cancelled);
    }
    if phase.is_none() && startup_elapsed >= Duration::from_secs(u64::from(startup.min(limit))) {
        return Some(Stop::StartupTimeout);
    }
    if attempt_elapsed >= Duration::from_secs(u64::from(limit)) {
        return Some(if phase == Some(Segment::Warmup) {
            Stop::WarmupTimeout
        } else {
            Stop::Timeout
        });
    }
    None
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Status {
    Completed,
    Cancelled,
    TimedOut,
    NoGameplay,
    WarmupTimeout,
    WarmupIncomplete,
    TitleFailed,
    PrecompileFailed,
    DeviceLost,
    FlightInterrupted,
    NoPresentProgress,
    IncompleteEvidence,
    ExportFailed,
}

impl std::fmt::Display for Status {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

pub(crate) fn collect(
    evidence: &mut Evidence,
    ran: Option<Ran>,
    cancelled: bool,
    at_ns: u64,
) -> Status {
    let (exit, stop, messages, transport_errors) = ran.map_or((None, None, Vec::new(), 0), |ran| {
        (Some(ran.exit), ran.stop, ran.said, ran.transport_errors)
    });
    let mut device_lost = false;
    let mut loaded_title = None;
    let mut flight = None;
    let mut flush = None;
    let mut phase = None;
    let mut startup_timed_out = false;
    let mut malformed = transport_errors != 0;
    for message in messages {
        match message {
            Message::BenchmarkRoute { hash } => {
                malformed |= evidence.route_hash.replace(hash).is_some()
            }
            Message::BenchmarkTitle { build_id } => {
                malformed |= loaded_title.replace(build_id).is_some()
            }
            Message::BenchmarkEvent { event } => {
                match event.kind {
                    EventKind::SegmentStarted { segment } => phase = Some(segment),
                    EventKind::RunEnded { outcome } => {
                        malformed |= flight.replace(outcome).is_some()
                    }
                    _ => {}
                }
                malformed |= flush.is_some();
                evidence.events.push(event);
            }
            Message::BenchmarkFlush {
                seq,
                at_ns,
                lost_events,
                no_present_progress,
            } => {
                malformed |= flush
                    .replace((seq, at_ns, lost_events, no_present_progress))
                    .is_some();
            }
            Message::DeviceLost { .. } => device_lost = true,
            Message::BenchmarkStartupTimedOut => startup_timed_out = true,
            Message::BenchmarkMenu { graphics } => {
                if let Some(snapshot) = evidence.launch_snapshot.as_mut() {
                    malformed |= snapshot.menu.replace(graphics).is_some();
                }
            }
            Message::BenchmarkDisplay {
                output,
                render,
                upscaler,
                frame_generation,
            } => evidence.provenance.record_display(output, render, upscaler, frame_generation),
            Message::BenchmarkFrameGeneration { active } => {
                evidence.provenance.frame_generation = Some(active);
            }
            _ => {}
        }
    }
    evidence.provenance.title_build_id = loaded_title;
    evidence.events.sort_by_key(|event| event.seq);
    let (status, forced) = match (stop, exit, phase, flight, flush) {
        _ if device_lost => (Status::DeviceLost, Some(RunOutcome::DeviceLost)),
        _ if cancelled || stop == Some(Stop::Cancelled) => {
            (Status::Cancelled, Some(RunOutcome::Interrupted))
        }
        (Some(Stop::StartupTimeout), ..) => (Status::NoGameplay, Some(RunOutcome::Interrupted)),
        _ if startup_timed_out => (Status::NoGameplay, Some(RunOutcome::Interrupted)),
        (Some(Stop::WarmupTimeout), ..) => (Status::WarmupTimeout, Some(RunOutcome::Interrupted)),
        (Some(Stop::Timeout), ..) => (Status::TimedOut, Some(RunOutcome::Interrupted)),
        (_, Some(Exit::Signal(_) | Exit::Code(1..)), ..) | (_, None, ..) => {
            (Status::TitleFailed, Some(RunOutcome::TitleFailed))
        }
        (_, _, _, Some(RunOutcome::Interrupted), _) => (Status::FlightInterrupted, None),
        (_, _, _, Some(RunOutcome::Completed), Some((_, _, _, true))) => {
            (Status::NoPresentProgress, None)
        }
        (_, _, None, _, _) => (Status::NoGameplay, None),
        (_, _, Some(Segment::Warmup), _, _) => (Status::WarmupIncomplete, None),
        (_, _, _, Some(RunOutcome::Completed), Some(_)) if !malformed => (Status::Completed, None),
        _ => (Status::IncompleteEvidence, None),
    };
    if let Some(outcome) = forced
        && !force_end(&mut evidence.events, at_ns, outcome)
    {
        malformed |= flush.is_some();
    }
    if let Some((seq, at_ns, lost_events, no_progress)) = flush {
        let conflicting_progress = no_progress
            && stats::measured_window(evidence)
                .is_some_and(|window| !stats::intervals(evidence, window).is_empty());
        let outcome = if malformed || conflicting_progress || flight.is_none() || stop.is_some() {
            FlushOutcome::Incomplete
        } else {
            FlushOutcome::Complete
        };
        evidence.events.push(Event {
            seq,
            at_ns,
            kind: EventKind::Flush {
                outcome,
                lost_events: lost_events
                    .max(transport_errors)
                    .max(sequence_gaps(&evidence.events, seq)),
            },
        });
    } else {
        incomplete_flush(&mut evidence.events, at_ns, transport_errors);
    }
    status
}

fn sequence_gaps(events: &[Event], terminal_seq: u64) -> u64 {
    let mut previous: u64 = 0;
    let mut missing = 0;
    for seq in events
        .iter()
        .map(|event| event.seq)
        .chain(std::iter::once(terminal_seq))
    {
        missing += seq.saturating_sub(previous.saturating_add(1));
        previous = previous.max(seq);
    }
    missing
}

pub(crate) fn incomplete_flush(events: &mut Vec<Event>, at_ns: u64, transport_errors: u64) {
    let seq = next_after(events);
    let lost_events = transport_errors.max(sequence_gaps(events, seq));
    events.push(Event {
        seq,
        at_ns: MonotonicNs(at_ns),
        kind: EventKind::Flush {
            outcome: FlushOutcome::Incomplete,
            lost_events,
        },
    });
}

fn next_after(events: &[Event]) -> u64 {
    events.last().map_or(1, |event| event.seq.saturating_add(1))
}

pub(crate) fn force_end(events: &mut Vec<Event>, at_ns: u64, outcome: RunOutcome) -> bool {
    if let Some(end) = events
        .iter_mut()
        .rfind(|event| matches!(event.kind, EventKind::RunEnded { .. }))
    {
        end.kind = EventKind::RunEnded { outcome };
        return true;
    }
    let seq = next_after(events);
    events.push(Event {
        seq,
        at_ns: MonotonicNs(at_ns),
        kind: EventKind::RunEnded { outcome },
    });
    false
}

pub(crate) fn exit_code(status: Status) -> u8 {
    match status {
        Status::Completed => 0,
        Status::Cancelled => 130,
        Status::TimedOut | Status::WarmupTimeout => 124,
        _ => 1,
    }
}

pub(crate) fn report(evidence: Evidence) -> Report {
    Report {
        schema_version: SCHEMA_VERSION,
        statistics: stats::measured(&evidence),
        evidence,
    }
}

pub(crate) fn tool_failure(error: impl std::fmt::Display) -> Failure {
    Failure::Tool(error.to_string())
}

pub(crate) fn now_ns() -> u64 {
    pengvin_linux::clock::monotonic().as_nanos() as u64
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::*;
    use crate::benchmark::provenance;
    use crate::benchmark::stats::test_fixture::complete_run;
    use crate::run::session::take_run_lock;
    use crate::run::spec::Spec;

    const BUILD: &str = "pe-00000001-00000002-fixture";

    #[test]
    fn the_gui_benchmarks_its_own_config_file_and_a_profile_with_a_leading_hyphen() {
        let file = std::path::Path::new("/bundle/-mods/pengvin.toml");
        let cli = from_gui(Some(file), Some("-fixture")).unwrap();
        let asked = cli.config.asked(None, None).unwrap();

        assert_eq!(asked.profile.as_deref(), Some("-fixture"));
        assert_eq!(asked.file.as_deref(), Some(file));
    }

    #[test]
    fn embedded_route_check_reproduces_the_committed_motion_report() {
        let (passes, bytes) = route_report(None, None).unwrap();
        assert!(passes);
        let produced: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let committed: serde_json::Value =
            serde_json::from_slice(include_bytes!("../../../../contract/benchmark-route-report.json")).unwrap();
        assert!(
            reports_match(&produced, &committed),
            "the check no longer reproduces the committed motion report"
        );
    }

    /// Same document, allowing a number to differ by floating-point rounding: the last decimal of a
    /// metric can land one ULP apart on another host's arithmetic without the route changing.
    fn reports_match(produced: &serde_json::Value, committed: &serde_json::Value) -> bool {
        use serde_json::Value;

        match (produced, committed) {
            (Value::Number(a), Value::Number(b)) => match (a.as_f64(), b.as_f64()) {
                (Some(a), Some(b)) => {
                    let scale = a.abs().max(b.abs()).max(1.0);
                    (a - b).abs() <= 1e-12 * scale
                }
                _ => a == b,
            },
            (Value::Array(a), Value::Array(b)) => {
                a.len() == b.len() && a.iter().zip(b).all(|(a, b)| reports_match(a, b))
            }
            (Value::Object(a), Value::Object(b)) => {
                a.len() == b.len()
                    && a.iter()
                        .all(|(key, value)| b.get(key).is_some_and(|b| reports_match(value, b)))
            }
            (a, b) => a == b,
        }
    }

    #[test]
    fn each_attempt_gets_its_startup_and_overall_windows() {
        let fresh = crate::run::session::HostClock::default().stop_times(0, 181_000_000_000);
        let cases = [
            (
                "fresh host clock past the first startup window",
                fresh.attempt,
                fresh.startup,
                fresh.phase,
                180,
                900,
                Some(Stop::StartupTimeout),
            ),
            (
                "restarted attempt inside the startup window",
                Duration::from_secs(5),
                Duration::from_secs(5),
                None,
                180,
                600,
                None,
            ),
            (
                "restarted attempt past the startup window",
                Duration::from_secs(5),
                Duration::from_secs(181),
                None,
                180,
                600,
                Some(Stop::StartupTimeout),
            ),
            (
                "measured attempt past the overall limit",
                Duration::from_secs(700),
                Duration::from_secs(5),
                Some(Segment::Measured),
                180,
                600,
                Some(Stop::Timeout),
            ),
        ];
        for (case, elapsed, startup_elapsed, phase, startup, limit, expected) in cases {
            assert_eq!(
                deadline(false, elapsed, startup_elapsed, phase, startup, limit),
                expected,
                "{case}"
            );
        }
    }

    fn fake_child(messages: &[Message], action: &str, watch: Supervision<'_>) -> Ran {
        let _serial = crate::run::TEST_SERIAL
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let directory = tempfile::tempdir().unwrap();
        let executable = directory.path().join("fake-title");
        let mut script = String::from("#!/bin/sh\n");
        for message in messages {
            let line = serde_json::to_string(message)
                .unwrap()
                .replace('\'', "'\\''");
            script.push_str(&format!("printf '%s\\n' '{line}' >\"/proc/self/fd/$5\"\n"));
        }
        script.push_str(action);
        fs::write(&executable, script).unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let spec = Spec {
            unit: None,
            exe: executable,
            command: "title",
            env: Default::default(),
            handoff: (),
            channel: true,
            inherit: vec![],
            tail: vec![],
        };
        child::supervised(&spec, &Reporter::new(false), None, watch)
            .unwrap()
            .unwrap()
    }

    fn simulated_flight(evidence: &mut Evidence, no_present_progress: bool) -> Vec<Message> {
        let mut messages = vec![
            Message::BenchmarkRoute {
                hash: evidence.route_hash.take().unwrap(),
            },
            Message::BenchmarkTitle {
                build_id: BUILD.into(),
            },
        ];
        for event in std::mem::take(&mut evidence.events) {
            messages.push(match event.kind {
                EventKind::Flush { lost_events, .. } => Message::BenchmarkFlush {
                    seq: event.seq,
                    at_ns: event.at_ns,
                    lost_events,
                    no_present_progress,
                },
                _ => Message::BenchmarkEvent { event },
            });
        }
        messages
    }

    #[test]
    fn the_display_the_title_reported_replaces_the_requested_extents_in_its_evidence() {
        let cases = [
            ("fsr4 applied", "fsr4:quality", true),
            ("the title's own upscaler", "title", false),
        ];
        for (case, want, boot_fg) in cases {
            let mut evidence = complete_run(&[16]);
            evidence.provenance.output_extent_px = Some([1920, 1080]);
            evidence.provenance.render_extent_px = Some([1280, 720]);
            evidence.provenance.upscaler = Some("ultra_quality".into());
            evidence.provenance.frame_generation = Some(true);
            let mut messages = simulated_flight(&mut evidence, false);
            messages.push(Message::BenchmarkDisplay {
                output: [2560, 1440],
                render: [1706, 960],
                upscaler: want.to_owned(),
                frame_generation: boot_fg,
            });
            if boot_fg {
                messages.push(Message::BenchmarkFrameGeneration { active: false });
            }

            let status = collect(
                &mut evidence,
                Some(Ran {
                    exit: Exit::Code(0),
                    said: messages,
                    stop: None,
                    transport_errors: 0,
                }),
                false,
                5_000_000_000,
            );

            assert_eq!(status, Status::Completed, "case {case}");
            assert_eq!(
                evidence.provenance.output_extent_px,
                Some([2560, 1440]),
                "case {case}"
            );
            assert_eq!(
                evidence.provenance.render_extent_px,
                Some([1706, 960]),
                "case {case}"
            );
            assert_eq!(evidence.provenance.upscaler.as_deref(), Some(want), "case {case}");
            assert_eq!(
                evidence.provenance.frame_generation,
                Some(false),
                "case {case}"
            );
        }
    }

    #[test]
    fn benchmark_child_outcomes_and_evidence_survive_supervision() {
        let cases = [
            ("success", Status::Completed),
            ("cancel", Status::Cancelled),
            ("timeout", Status::TimedOut),
            ("warmup", Status::WarmupTimeout),
            ("warmup_exit", Status::WarmupIncomplete),
            ("crash", Status::TitleFailed),
            ("no_gameplay", Status::NoGameplay),
            ("no_new_presents", Status::NoPresentProgress),
            ("missing_flush", Status::IncompleteEvidence),
        ];
        for (case, expected) in cases {
            let mut evidence = complete_run(if case == "no_new_presents" {
                &[]
            } else {
                &[16]
            });
            let mut messages = simulated_flight(&mut evidence, case == "no_new_presents");
            let action = match case {
                "cancel" | "timeout" => {
                    let before_present = messages
                        .iter()
                        .position(|message| {
                            matches!(
                                message,
                                Message::BenchmarkEvent {
                                    event: Event {
                                        kind: EventKind::SegmentStarted {
                                            segment: Segment::Measured
                                        },
                                        ..
                                    }
                                }
                            )
                        })
                        .unwrap();
                    messages.truncate(before_present + 1);
                    "exec /bin/sleep 30\n"
                }
                "warmup" | "warmup_exit" => {
                    messages.truncate(3);
                    if case == "warmup" {
                        "exec /bin/sleep 30\n"
                    } else {
                        "exit 0\n"
                    }
                }
                "no_gameplay" => {
                    messages.clear();
                    "exit 0\n"
                }
                "crash" => "kill -KILL $$\n",
                "missing_flush" => {
                    messages.pop();
                    "exit 0\n"
                }
                _ => "exit 0\n",
            };
            let phase = Mutex::new(None);
            let heard = |message: &Message, _: u64| {
                if let Message::BenchmarkEvent {
                    event:
                        Event {
                            kind: EventKind::SegmentStarted { segment },
                            ..
                        },
                } = message
                {
                    *phase.lock().unwrap() = Some(*segment);
                }
            };
            let stop = || {
                let phase = *phase.lock().unwrap();
                let elapsed = if phase.is_some() && matches!(case, "timeout" | "warmup") {
                    Duration::from_secs(60)
                } else {
                    Duration::ZERO
                };
                deadline(
                    case == "cancel" && phase == Some(Segment::Measured),
                    elapsed,
                    elapsed,
                    phase,
                    10,
                    60,
                )
            };
            let ran = fake_child(
                &messages,
                action,
                Supervision {
                    heard: &heard,
                    stop: &stop,
                },
            );
            let status = collect(&mut evidence, Some(ran), false, 5_000_000_000);
            let report = report(evidence);
            assert_eq!(status, expected, "{case}");
            let has_intervals = matches!(
                case,
                "success" | "crash" | "missing_flush"
            );
            assert_eq!(report.statistics.is_some(), has_intervals, "{case}");
            assert!(
                matches!(
                    report.evidence.events.last().map(|event| &event.kind),
                    Some(EventKind::Flush { .. })
                ),
                "{case}"
            );
        }
    }

    #[test]
    fn a_stopped_run_records_whether_the_terminal_flush_completed() {
        let cases = [
            ("the title failed after a complete flush", true, FlushOutcome::Complete),
            ("the title stopped before the terminal flush", false, FlushOutcome::Incomplete),
        ];
        for (case, flushed, expected) in cases {
            let mut evidence = complete_run(&[16]);
            let mut messages = simulated_flight(&mut evidence, false);
            if !flushed {
                messages.retain(|message| !matches!(message, Message::BenchmarkFlush { .. }));
            }
            let status = collect(
                &mut evidence,
                Some(Ran {
                    exit: Exit::Code(1),
                    said: messages,
                    stop: None,
                    transport_errors: 0,
                }),
                false,
                5_000_000_000,
            );
            let flush = evidence.events.last().map(|event| &event.kind);

            assert_eq!(status, Status::TitleFailed, "{case}");
            assert!(
                matches!(flush, Some(EventKind::Flush { outcome, .. }) if *outcome == expected),
                "{case}: {flush:?}"
            );
        }
    }

    #[test]
    fn benchmark_export_uses_only_the_requested_record() {
        let directory = tempfile::tempdir().unwrap();
        let logs = directory.path();
        let first = new_run_id().unwrap();
        let second = new_run_id().unwrap();
        let record = |id: &RunId| logs.join(format!("{}.benchmark.json", id.0));
        for id in [&first, &second] {
            let mut evidence = complete_run(&[16]);
            evidence.run_id = id.clone();
            evidence.launch_snapshot = Some(provenance::sanitize_snapshot(id.clone(), [], []));
            let report = report(evidence);
            export::write(&report, &record(id)).unwrap();
        }
        let destination = logs.join("shared.json");
        export_record(logs, &first.0, &destination).unwrap();
        let shared: Report = serde_json::from_reader(File::open(&destination).unwrap()).unwrap();
        assert_eq!(shared.evidence.run_id, first);
        assert!(export_record(logs, "../last", &destination).is_err());
        fs::copy(record(&second), record(&first)).unwrap();
        assert!(export_record(logs, &first.0, &destination).is_err());
        assert_eq!(
            serde_json::from_reader::<_, Report>(File::open(destination).unwrap())
                .unwrap()
                .evidence
                .run_id,
            first
        );
    }

    #[test]
    fn benchmark_holds_the_shared_run_lock_until_after_the_child_drains() {
        // A concurrent fork in another test can inherit the lock until exec, even
        // after the parent drops it. Only the supervised child belongs in this check.
        const CHILD: &str = "own-process";
        if !std::env::args().any(|arg| arg == CHILD) {
            let name = "benchmark::cli::tests::benchmark_holds_the_shared_run_lock_until_after_the_child_drains";
            let out = std::process::Command::new(std::env::current_exe().unwrap())
                .args([name, "--exact", "--nocapture", "--test-threads=1", CHILD])
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&out.stdout);
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert!(out.status.success() && stdout.contains("1 passed"), "{stdout}{stderr}");
            return;
        }
        let state = tempfile::tempdir().unwrap();
        let lock = take_run_lock(state.path(), "pengvin benchmark", None).unwrap();
        let refused = AtomicBool::new(false);
        let heard = |message: &Message, _: u64| {
            if !matches!(message, Message::Started) {
                return;
            }
            refused.store(
                matches!(
                    take_run_lock(state.path(), "pengvin run", None),
                    Err(Failure::Locked(_))
                ),
                Ordering::Release,
            );
        };
        let stop = || refused.load(Ordering::Acquire).then_some(Stop::Cancelled);
        let ran = fake_child(
            &[],
            r#"sigblk=$(awk '$1 == "SigBlk:" { print $2 }' /proc/self/status)
printf '{"message":"failed","why":"SigBlk=%s"}\n' "$sigblk" >"/proc/self/fd/$5"
trap 'printf "%s\n" "{\"message\":\"checkpoint\"}" >"/proc/self/fd/$5"; exit 0' TERM
printf '%s\n' '{"message":"started"}' >"/proc/self/fd/$5"
/bin/sleep 30 &
wait
"#,
            Supervision {
                heard: &heard,
                stop: &stop,
            },
        );
        assert_eq!(ran.stop, Some(Stop::Cancelled));
        assert!(ran.said.contains(&Message::Checkpoint), "{:?}", ran.said);
        drop(lock);
        assert!(take_run_lock(state.path(), "pengvin benchmark", None).is_ok());
    }

    #[cfg(feature = "launcher")]
    #[test]
    fn an_experiment_refuses_an_instrumented_host_or_one_with_mangohud() {
        let mut settings = Settings::default();
        let instrumented = cfg!(feature = "diagnostics") || pengvin_probe::ON;
        assert_eq!(experiment_blocker(&settings).is_some(), instrumented);
        settings.display.hud = true;
        assert!(experiment_blocker(&settings).is_some());
    }
}

#[cfg(feature = "launcher")]
/// `card` is the graphics card picked in the launcher, as Play gets it; None leaves the choice to the settings.
/// Runs take turns on `cards`, moving to the next after each run; with none, the settings pick the card.
pub(crate) fn services(config: Option<PathBuf>, cards: Vec<(u32, u32)>) -> pengvin_experiments::Services {
    let turn = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let next = turn.clone();
    pengvin_experiments::Services {
        profile: std::sync::Arc::new(move |profile| {
            let card = (!cards.is_empty()).then(|| cards[turn.load(std::sync::atomic::Ordering::Relaxed) % cards.len()]);
            experiment_profile(config.as_deref(), profile, card)
        }),
        next_card: std::sync::Arc::new(move || {
            next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }),
        validate: |config| {
            crate::settings::Settings::default()
                .measurement(None, config, false)
                .map(drop)
        },
        controls: crate::settings::measurement::catalog,
        report: experiment_report,
    }
}
#[cfg(feature = "launcher")]
fn experiment_profile(config: Option<&Path>, profile: Option<&str>, card: Option<(u32, u32)>) -> anyhow::Result<pengvin_experiments::Profile> {
    let mut flags = vec![Flag::without_mods()];
    if let Some(card) = card {
        flags.push(run::gpu_flag(card).map_err(|error| anyhow::anyhow!("{}", error.message()))?);
    }
    let resolved = crate::settings::resolve(config, profile.filter(|p| *p != "default"), &flags)
        .map_err(|error| anyhow::anyhow!("{error}"))?;
    let settings = &resolved.settings;
    if let Some(why) = experiment_blocker(settings) {
        anyhow::bail!(why);
    }
    let cards = run::driver::gpus();
    let driver = run::driver::Driver::choose(settings, &cards);
    let gpu = settings
        .driver
        .gpu
        .map(|card| [card.vendor, card.device])
        .or_else(|| {
            driver.selected_gpu(settings, &cards)
                .and_then(|card| card.device_id().map(|device| [card.vendor, device]))
        });
    if matches!(
        settings.driver.vulkan,
        crate::settings::Vulkan::Manifest { .. }
    ) {
        anyhow::bail!("Experiments require a standard Vulkan driver.");
    }
    let base = settings.clone();
    let config = std::sync::Arc::new(move |variant: &pengvin_experiments::Config, legacy| {
        base.measurement(gpu, variant, legacy)
    });
    let game = settings
        .game
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("The title is not installed."))?;
    anyhow::ensure!(
        game.is_dir() && settings.paths.deps.is_absolute(),
        "The title is not installed."
    );
    Ok(pengvin_experiments::Profile {
        install_profile: pengvin_hle::modules::install_experiment_profile,
        gpu,
        mesa: driver.mesa(settings),
        game: game.to_path_buf(),
        shader_cache: settings.paths.cache.to_path_buf(),
        deps: settings.paths.deps.to_path_buf(),
        keep_free: settings.run.keep_free.mib(),
        compile_keep_free: settings.run.compile_keep_free.mib(),
        swap_max: settings.run.swap_max.mib(),
        config,
        check_graphics: crate::settings::Settings::check_graphics,
    })
}
#[cfg(feature = "launcher")]
fn experiment_blocker(settings: &Settings) -> Option<&'static str> {
    let dev = &settings.dev;
    if cfg!(feature = "diagnostics") || pengvin_probe::ON {
        Some("Benchmarks require a build without instrumentation.")
    } else if settings.display.hud {
        Some("Turn off MangoHud to run a benchmark.")
    } else if dev.threads_log.is_some() {
        Some("Remove dev.threads_log to run a benchmark.")
    } else if dev.hold_watchdog {
        Some("Turn off dev.hold_watchdog to run a benchmark.")
    } else if dev.marks {
        Some("Turn off dev.marks to run a benchmark.")
    } else if dev.present_limit.is_some() {
        Some("Remove dev.present_limit to run a benchmark.")
    } else if dev.script.geometry_probe.is_some() {
        Some("Remove dev.script.geometry_probe to run a benchmark.")
    } else if dev.draw_probe.is_some() {
        Some("Remove dev.draw_probe to run a benchmark.")
    } else if dev.keys.always.is_some() {
        Some("Remove dev.keys.always to run a benchmark.")
    } else if dev.keys.world.is_some() {
        Some("Remove dev.keys.world to run a benchmark.")
    } else {
        settings.driver.env.iter().find_map(|(key, value)| match key.as_str() {
            "MANGOHUD" if value == "1" => Some("Remove driver.env.MANGOHUD to run a benchmark."),
            "VK_INSTANCE_LAYERS" if !value.trim().is_empty() => {
                Some("Remove driver.env.VK_INSTANCE_LAYERS to run a benchmark.")
            }
            "VK_LOADER_LAYERS_ENABLE" if !value.trim().is_empty() => {
                Some("Remove driver.env.VK_LOADER_LAYERS_ENABLE to run a benchmark.")
            }
            _ => None,
        })
    }
}
#[cfg(feature = "launcher")]
fn experiment_report(
    file: File,
    revision: &str,
) -> Result<pengvin_experiments::Report, pengvin_experiments::ReportIssue> {
    use pengvin_experiments::ReportIssue;
    let report: Report = serde_json::from_reader(std::io::BufReader::new(file))
        .map_err(|e| if e.is_io() { ReportIssue::Unreadable } else { ReportIssue::InvalidJson })?;
    if !valid_run_id(&report.evidence.run_id.0) {
        return Err(ReportIssue::InvalidId);
    }
    if !matches!(report.schema_version, 4 | SCHEMA_VERSION) {
        return Err(ReportIssue::Incompatible);
    }
    let p = &report.evidence.provenance;
    if p.pengvin_revision.as_deref() != Some(revision) {
        return Err(ReportIssue::WrongBuild);
    }
    match p.frame_generation {
        Some(false) => {}
        Some(true) => return Err(ReportIssue::FrameGeneration),
        None => return Err(ReportIssue::UnknownFrameGeneration),
    }
    let measured = stats::measured_window(&report.evidence);
    let intervals = measured
        .map(|w| stats::intervals(&report.evidence, w))
        .unwrap_or_default();
    let completed = report.evidence.events.iter().any(|e| {
        matches!(
            e.kind,
            EventKind::RunEnded {
                outcome: RunOutcome::Completed
            }
        )
    });
    let valid = completed && measured.is_some();
    let stats = stats::measured(&report.evidence);
    let clean = |s: &Option<String>| {
        s.as_deref()
            .unwrap_or_default()
            .chars()
            .filter(|ch| !ch.is_control())
            .take(120)
            .collect::<String>()
    };
    let settings = pengvin_experiments::Effective {
        cpu: clean(&p.cpu),
        gpu: clean(&p.gpu),
        driver: clean(&p.driver),
        render: p.render_extent_px.unwrap_or_default(),
        output: p.output_extent_px.unwrap_or_default(),
        upscaler: clean(&p.upscaler),
        title: clean(&p.title_build_id),
        route: report
            .evidence
            .route_hash
            .as_ref()
            .map(|route| route.0.clone())
            .unwrap_or_default(),
        fg: "off".into(),
        ..Default::default()
    };
    Ok(pengvin_experiments::Report {
        settings,
        valid,
        intervals_ns: intervals,
        measured_ms: measured.map_or(0, |window| window.duration_ns() / 1_000_000),
        peak_vram: stats
            .as_ref()
            .and_then(|s| s.sampled_peak_vram_bytes)
            .unwrap_or(0),
        peak_ram: stats
            .as_ref()
            .and_then(|s| s.sampled_peak_ram_bytes)
            .unwrap_or(0),
    })
}
