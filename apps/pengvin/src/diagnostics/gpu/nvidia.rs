use pengvin_core::diagnostics::gpu::{Attribution, KERNEL_EVENTS, Nvidia, Xid};

use crate::run::record;

pub(super) const FELL_OFF_BUS: u32 = 79;
pub(super) const MMU_FAULT: u32 = 31;

const DETAIL_BYTES: usize = 200;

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
