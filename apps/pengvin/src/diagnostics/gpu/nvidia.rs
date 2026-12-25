use std::path::Path;

use pengvin_core::diagnostics::crash;
use pengvin_core::diagnostics::gpu::{Attribution, KERNEL_EVENTS, Nvidia, Xid};

use crate::run::record;

pub(super) const FELL_OFF_BUS: u32 = 79;
pub(super) const MMU_FAULT: u32 = 31;

const DETAIL_BYTES: usize = 200;
const DRIVER_LINES: usize = 6;
const REFUSALS: usize = 6;

fn detail(xid: &record::Xid) -> Option<String> {
    let mut said = match (&xid.error, &xid.info) {
        (Some(error), Some(info)) => format!("{error}, Info {info}"),
        (Some(error), None) => error.clone(),
        (None, Some(info)) => format!("Info {info}"),
        (None, None) => return None,
    };
    said.truncate(said.floor_char_boundary(DETAIL_BYTES));
    Some(said)
}

fn driver_line(line: &str) -> Option<&str> {
    let said = match line.split_once("nouveau ") {
        Some((_, rest)) => rest.split_once(": ")?.1,
        None => line.split_once("NVRM: ")?.1,
    };
    Some(said.trim()).filter(|said| !said.is_empty())
}

pub(super) fn refused(log: &Path) -> Option<String> {
    let log = std::fs::read(log).ok()?;
    let log = String::from_utf8_lossy(&log);
    let line = log.lines().rev().find_map(|line| line.split_once("NVK: the kernel refused submitted work: "))?;
    Some(format!("The kernel refused the last work sent to the card: {}", crash::reason(line.1.trim())))
}

pub(super) fn turned_down(log: &Path) -> Vec<String> {
    let Ok(log) = std::fs::read(log) else {
        return Vec::new();
    };
    String::from_utf8_lossy(&log)
        .lines()
        .filter_map(|line| {
            let (what, said) = match line.split_once("first refusal at ") {
                Some((_, said)) => ("refused at", said),
                None => ("ran out of", line.split_once("NVK: ran out of ")?.1),
            };
            Some(format!("The graphics driver {what} {}", crash::reason(said)))
        })
        .take(REFUSALS)
        .collect()
}

pub(super) fn wrote(kernel: Option<&str>, numbered: bool) -> Option<String> {
    let Some(kernel) = kernel else {
        return (!numbered).then(|| "The kernel log couldn't be read, so the reason the card stopped is missing".into());
    };
    let mut said: Vec<&str> = Vec::new();
    for line in kernel.lines().rev().filter_map(driver_line) {
        if said.len() == DRIVER_LINES {
            break;
        }
        if !said.contains(&line) {
            said.push(line);
        }
    }
    if said.is_empty() {
        return (!numbered).then(|| "The kernel log was read, and the graphics driver wrote nothing in it".into());
    }
    said.reverse();
    let said: Vec<String> = said.into_iter().map(crash::reason).collect();
    let number = if numbered { "" } else { "The kernel log gives no error number. " };
    Some(format!("{number}The graphics driver wrote: {}", said.join("; ")))
}

pub(super) fn facts(xids: &[record::Xid], title: Option<u32>) -> Nvidia {
    let fact = |xid: &record::Xid| Xid {
        number: xid.number,
        attribution: match (xid.pid, title) {
            (Some(pid), Some(title)) if pid == title => Attribution::Title,
            _ => Attribution::Unattributed,
        },
        gpu_wide: xid.gpu_wide(),
        fatal: xid.is_fatal(),
        channel: xid
            .channel
            .as_deref()
            .and_then(|channel| u32::from_str_radix(channel.trim_start_matches("0x"), 16).ok()),
        detail: detail(xid),
    };
    Nvidia {
        xids: xids.iter().take(KERNEL_EVENTS).map(fact).collect(),
    }
}
