//! Native game physique attributes (Weight = 14, Muscle = 29; Kerosene 0.12.0 `training_data.cpp`).
//! Shared state between the Body tab UI (`body_panel.rs`) and `villain-wear::fitness` (script thread).

use std::sync::{Mutex, MutexGuard};

pub const ATTR_WEIGHT: i32 = 14;
pub const ATTR_MUSCLE: i32 = 29;
pub const MIN_RANK: i32 = 0;
pub const MAX_RANK: i32 = 100;
pub const DEFAULT_RANK: i32 = 50;

/// Metaped slot for the live fitness shape piece (Modmee 0.31.20 `story_body.inc`).
pub const FITNESS_SLOT: u32 = 0x1E04_7664;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FitnessCtl {
    pub label: &'static str,
    pub attr: i32,
}

pub const CTLS: [FitnessCtl; 2] = [
    FitnessCtl { label: "Weight (Game)", attr: ATTR_WEIGHT },
    FitnessCtl { label: "Muscle (Game)", attr: ATTR_MUSCLE },
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FitnessShared {
    pub enabled: bool,
    pub ready: bool,
    /// Edited lead: `Some(0)` = Lucia, `Some(1)` = Jason, `None` = non-lead.
    pub lead: Option<usize>,
    /// Current UI values `[weight, muscle]` in `0..=100`.
    pub values: [i32; 2],
    /// Own/loaded values when the menu opened or last saved on Wear.
    pub own: [i32; 2],
    pub rev: u64,
    pub loaded_rev: u64,
}

static FITNESS: Mutex<FitnessShared> = Mutex::new(FitnessShared {
    enabled: false,
    ready: false,
    lead: None,
    values: [50, 50],
    own: [50, 50],
    rev: 0,
    loaded_rev: 0,
});

pub fn lock() -> MutexGuard<'static, FitnessShared> {
    FITNESS.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn try_lock() -> Option<MutexGuard<'static, FitnessShared>> {
    FITNESS.try_lock().ok()
}

pub fn clamp_rank(v: i32) -> i32 {
    v.clamp(MIN_RANK, MAX_RANK)
}

/// UI sets control `idx` (0 = Weight, 1 = Muscle) to `rank` (`0..=100`).
pub fn ui_set(idx: usize, rank: i32) -> bool {
    if idx >= CTLS.len() {
        return false;
    }
    let r = clamp_rank(rank);
    let mut g = lock();
    if !g.enabled || !g.ready || g.lead.is_none() || g.values[idx] == r {
        return false;
    }
    g.values[idx] = r;
    g.rev += 1;
    true
}

/// UI resets control `idx` back to `DEFAULT_RANK` (50).
pub fn ui_reset_one(idx: usize) -> bool {
    if idx >= CTLS.len() {
        return false;
    }
    let mut g = lock();
    if !g.enabled || !g.ready || g.lead.is_none() || g.values[idx] == DEFAULT_RANK {
        return false;
    }
    g.values[idx] = DEFAULT_RANK;
    g.rev += 1;
    true
}

/// UI resets both Weight and Muscle back to `DEFAULT_RANK` (50).
pub fn ui_reset_all() -> bool {
    let mut g = lock();
    if !g.enabled || !g.ready || g.lead.is_none() || g.values == [DEFAULT_RANK, DEFAULT_RANK] {
        return false;
    }
    g.values = [DEFAULT_RANK, DEFAULT_RANK];
    g.rev += 1;
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamp_and_rev_bump() {
        *lock() = FitnessShared { enabled: true, ready: true, lead: Some(0), values: [40, 60], own: [40, 60], rev: 0, loaded_rev: 0 };
        assert!(ui_set(0, 150));
        assert_eq!(lock().values[0], 100);
        assert_eq!(lock().rev, 1);
        assert!(!ui_set(0, 100), "same value does not bump rev");
        assert!(ui_set(1, -25));
        assert_eq!(lock().values[1], 0);
        assert!(!ui_set(2, 50), "out of range idx rejected");
        assert!(ui_reset_one(0));
        assert_eq!(lock().values[0], DEFAULT_RANK);
        assert!(ui_reset_all());
        assert_eq!(lock().values, [DEFAULT_RANK, DEFAULT_RANK]);
        assert!(!ui_reset_all(), "already at default does not bump rev");
        assert!(try_lock().is_some());
        lock().enabled = false;
        assert!(!ui_set(0, 80));
        assert!(!ui_reset_one(0));
        assert!(!ui_reset_all());
    }
}
