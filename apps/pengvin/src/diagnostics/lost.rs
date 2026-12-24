use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use anyhow::Result;
use pengvin_core::diagnostics::crash::{self, Crash, Kind, Memory, Stage};
use pengvin_core::diagnostics::{Outcome, Stability};
use serde::{Deserialize, Serialize};

use super::{gpu, home, now, storage};
use crate::run::{self, bus::Bus, child::Exit, record};

const SLACK: u64 = 90;
const SHUTDOWN: [&str; 3] = ["systemd[1]: Stopped target ", "Journal stopped", "systemd-shutdown"];

#[derive(Serialize, Deserialize)]
struct Trace {
    report: String,
    boot: String,
    started: u64,
    launcher: u32,
    title: u32,
    group: String,
}

fn path() -> PathBuf {
    home().join("session.json")
}

fn boot() -> Option<String> {
    let id = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").ok()?;
    Some(id.trim().replace('-', ""))
}

fn group() -> String {
    std::fs::read_to_string("/proc/self/cgroup")
        .unwrap_or_default()
        .lines()
        .find_map(|line| line.strip_prefix("0::"))
        .unwrap_or_default()
        .to_owned()
}

pub(super) fn began(report: &str, title: u32) {
    let Some(boot) = boot() else {
        return;
    };
    let trace = Trace {
        report: report.to_owned(),
        boot,
        started: now(),
        launcher: std::process::id(),
        title,
        group: group(),
    };
    let saved = serde_json::to_vec(&trace)
        .map_err(std::io::Error::from)
        .and_then(|trace| std::fs::write(path(), trace));
    if let Err(error) = saved {
        tracing::warn!(%error, "A lost session will not say how it ended");
    }
}

pub(super) fn ended() {
    let _ = std::fs::remove_file(path());
}

pub(super) fn settle() {
    let Ok(trace) = std::fs::read(path()) else {
        return;
    };
    ended();
    let Ok(trace) = serde_json::from_slice::<Trace>(&trace) else {
        return;
    };
    let settled = storage::settle(&trace.report, |created, report| {
        let alive = created + u64::from(report.duration_secs);
        explain(&trace, alive, report)
    });
    if let Err(error) = settled {
        tracing::warn!(%error, "Could not say how the last session ended");
    }
}

impl Trace {
    fn journal(&self, args: &[&str]) -> Option<String> {
        let boot = format!("--boot={}", self.boot);
        let mut journal = vec!["journalctl", "--no-pager", "--quiet", &boot];
        journal.extend(args);
        let plain = Command::new(journal[0])
            .args(&journal[1..])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()
            .filter(|output| output.status.success() && !output.stdout.is_empty())
            .map(|output| output.stdout);
        let bytes = plain.or_else(|| run::plan::sudo(&journal))?;
        Some(String::from_utf8_lossy(&bytes).into_owned())
    }

    fn during(&self, alive: u64, filter: &str) -> Option<String> {
        let since = format!("--since=@{}", self.started);
        let until = format!("--until=@{}", alive + SLACK);
        self.journal(&[&since, &until, filter])
    }

    fn killed_for_memory(&self, alive: u64, kernel: &str) -> bool {
        let killed = |pid: u32| {
            let pid = pid.to_string();
            kernel
                .lines()
                .filter_map(|line| line.split_once("ut of memory: Killed process "))
                .any(|(_, rest)| rest.split_whitespace().next() == Some(pid.as_str()))
        };
        if killed(self.title) || killed(self.launcher) {
            return true;
        }
        let daemon = self.during(alive, "SYSLOG_IDENTIFIER=systemd-oomd");
        daemon.unwrap_or_default().lines().any(|line| {
            line.contains("Killed ")
                && (line.contains("pengvin-title-")
                    || (self.group.len() > 1 && line.contains(&self.group)))
        })
    }

    fn ending(&self, alive: u64) -> &'static str {
        if boot().as_deref() != Some(self.boot.as_str()) {
            let Some(tail) = self.journal(&["--lines=200", "--output=short-unix"]) else {
                return "not_in_journal";
            };
            let last = tail
                .lines()
                .last()
                .and_then(|line| line.split('.').next()?.parse::<u64>().ok())
                .unwrap_or(0);
            if last <= alive + SLACK {
                return if SHUTDOWN.iter().any(|sign| tail.contains(sign)) {
                    "computer_shut_down"
                } else {
                    "computer_stopped"
                };
            }
        }
        let crashed = format!("Process {} ", self.launcher);
        let dumped = self.during(alive, "SYSLOG_IDENTIFIER=systemd-coredump");
        if dumped.is_some_and(|text| text.contains(&crashed)) {
            return "launcher_crashed";
        }
        let logins = self.during(alive, "SYSLOG_IDENTIFIER=systemd-logind");
        if logins.is_some_and(|text| text.contains("logged out")) {
            return "desktop_session_ended";
        }
        "launcher_ended"
    }
}

fn explain(trace: &Trace, alive: u64, report: &mut Stability) -> Result<()> {
    let mut lost = Crash {
        kind: Kind::Interrupted,
        stage: Stage::Running,
        ..Crash::default()
    };
    if let Some(kernel) = trace.during(alive, "_TRANSPORT=kernel") {
        let mut log = tempfile::NamedTempFile::new_in(home())?;
        log.write_all(kernel.as_bytes())?;
        let gpus = pengvin_core::gpu::gpus();
        let bus = Bus::of(&gpus);
        let title = Some(trace.title);
        let facts = record::scan_kernel(Some(log.path()), title, &gpus);
        let killed = Exit::Signal(libc::SIGKILL);
        if record::outcome(killed, false, false, &facts, None) == run::Outcome::DeviceLost {
            let found = gpu::collect(&gpu::Evidence {
                said: &[],
                kernel_log: Some(log.path()),
                kernel: &facts,
                dump: None,
                title_pid: title,
                gpus: &gpus,
                bus: bus.as_ref(),
            });
            report.outcome = Outcome::DeviceLost;
            report.gpu = found.fault.map(|mut fault| {
                fault.memory.pressure = None;
                fault
            });
            return Ok(());
        }
        if trace.killed_for_memory(alive, &kernel) {
            report.outcome = Outcome::Killed;
            report.signal = Some(libc::SIGKILL);
            lost.kind = Kind::OutOfMemory;
            lost.signature = crash::signature(lost.kind, "", &[]);
            lost.memory = Some(Memory {
                oom_kills: 1,
                ..Memory::default()
            });
            report.crash = Some(lost);
            return Ok(());
        }
    }
    trace.ending(alive).clone_into(&mut lost.subsystem);
    report.crash = Some(lost);
    Ok(())
}
