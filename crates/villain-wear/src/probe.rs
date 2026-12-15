//! Experiment 1: READ-ONLY game-state logging. A worker-side sampler that reads plain game memory with
//! `mem::bytes` (ReadProcessMemory: an unreadable address is a failed read, never a fault) about ten times a second
//! and logs what CHANGED. It installs no hook, writes no memory, calls no game function and touches no input. It is
//! switched on only by `probe = on` in villain-wear-render.txt.
//!
//! Purpose (findings AB2, AB3, DESIGN.md "Remaining runtime experiments" 1): learn which fields flip when the
//! player pauses, drives, is in a cutscene, loads, saves, so that the Wardrobe Studio's safe-entry gates can rest on
//! evidence. Every address is an RVA from the AB reports; each is logged once at the start so a wrong one is obvious.
//! The decoded values are raw on purpose (hex bytes, f32): nothing here assumes a meaning that is not proven.

use std::time::{Duration, Instant};

use crate::mem;

/// A field read from the game: name, RVA, byte length, how to show it.
struct Field {
    name: &'static str,
    rva: usize,
    len: usize,
    show: Show,
    /// Volatile fields (positions, camera, frame counters) are logged at most once a second.
    volatile: bool,
}

#[derive(Clone, Copy)]
enum Show {
    Hex,
    U8,
    U32,
    I32,
    F32,
    F32s,
    U64,
}

const fn f(name: &'static str, rva: usize, len: usize, show: Show, volatile: bool) -> Field {
    Field { name, rva, len, show, volatile }
}

/// Fields read straight from the image (absolute RVAs).
const GLOBALS: &[Field] = &[
    f("player_ped_ptr", 0x0ab5_6e38, 8, Show::U64, false),
    f("vehicle_ptr", 0x0ab7_60c8, 8, Show::U64, false),
    f("game_paused_byte", 0x0744_6278, 1, Show::U8, false),
    f("clock_pause_byte", 0x0800_4560, 1, Show::U8, false),
    f("clock_hms", 0x0ab5_cdd0, 12, Show::I32, false), // 0xab5cdc0 + 0x10, +0x14, +0x18
    f("time_scale_0x6df5b80", 0x06df_5b80, 4, Show::F32, false),
    f("time_scale_store_0x6dd88f4", 0x06dd_88f4, 4, Show::F32, false),
    f("time_scale_slots_0x6dd88f0", 0x06dd_88f0, 28, Show::F32s, false),
    f("time_scale_guard_0x98f8278", 0x098f_8278, 1, Show::U8, false),
    f("flags_0xabbe2e0", 0x0abb_e2e0, 2, Show::Hex, false),
    f("weather_count_and_ptr", 0x0ab4_5e80, 0x40, Show::Hex, false),
    f("weather_prev_next_interp", 0x0ab4_6190, 12, Show::Hex, false), // struct 0xab45e80 + 0x310, +0x314, +0x318
    f("weather_lock_byte", 0x0ab4_61d0, 1, Show::U8, false),
    f("ped_density_0x6dd5880", 0x06dd_5880, 0x40, Show::F32s, false),
    f("vehicle_density_0x6dc9b8c", 0x06dc_9b8c, 0x10, Show::F32s, false),
    f("mission_mgr_0x7bdbff0", 0x07bd_bff0, 32, Show::Hex, false),
    f("cam_render_frames_0xa94bbb0", 0x0a94_bbb0, 4, Show::U32, true),
    f("cam_block_pos_0xa02cf70", 0x0a02_cf70, 16, Show::Hex, true), // block 0xa02cf40 + 0x30 (packed position)
    f("cam_fov_0xa02cf90", 0x0a02_cf90, 4, Show::F32, true),
    f("map_focus_pos_0xab56f50", 0x0ab5_6f50, 16, Show::Hex, true),
    f("map_focus_priority_0xab56f70", 0x0ab5_6f70, 4, Show::U32, false),
];

/// Fields read through the player ped pointer (offsets from the pointer).
const PED: &[(&str, usize, usize, Show, bool)] = &[
    ("ped_record_ptr+0x20", 0x20, 8, Show::U64, false),
    ("ped_heading_raw+0x50", 0x50, 4, Show::F32, true),
    ("ped_pos_packed+0x70", 0x70, 16, Show::Hex, true), // f32 lx, f32 ly, f32 z, i16 sector x, i16 sector y
    ("ped_entity_id+0x9c", 0x9c, 4, Show::U32, false),
];

/// Log lines allowed per run (a full play session at one change a second stays well under).
const MAX_LINES: usize = 30_000;

fn show(b: &[u8], how: Show) -> String {
    match how {
        Show::Hex => b.iter().map(|x| format!("{x:02x}")).collect::<Vec<_>>().join(" "),
        Show::U8 => format!("{}", b[0]),
        Show::U32 => format!("{}", u32::from_le_bytes(b[..4].try_into().unwrap())),
        Show::I32 => b.chunks_exact(4).map(|c| format!("{}", i32::from_le_bytes(c.try_into().unwrap()))).collect::<Vec<_>>().join(" "),
        Show::F32 => format!("{}", f32::from_le_bytes(b[..4].try_into().unwrap())),
        Show::F32s => b.chunks_exact(4).map(|c| format!("{}", f32::from_le_bytes(c.try_into().unwrap()))).collect::<Vec<_>>().join(" "),
        Show::U64 => format!("{:#x}", u64::from_le_bytes(b[..8].try_into().unwrap())),
    }
}

/// One sample: `(name, rendered value)` for every field; `?` when unreadable.
fn sample(base: usize) -> Vec<(String, String, bool)> {
    let mut out = Vec::with_capacity(GLOBALS.len() + PED.len());
    for fl in GLOBALS {
        let mut b = vec![0u8; fl.len];
        let v = if mem::bytes(base + fl.rva, &mut b) { show(&b, fl.show) } else { "?".to_string() };
        out.push((fl.name.to_string(), v, fl.volatile));
    }
    // the ped fields, through the pointer (an implausible pointer is shown as "no ped")
    let ped = mem::u64(base + 0x0ab5_6e38).unwrap_or(0) as usize;
    for (name, off, len, how, volatile) in PED {
        let v = if ped < 0x1_0000 {
            "no ped".to_string()
        } else {
            let mut b = vec![0u8; *len];
            if mem::bytes(ped + off, &mut b) { show(&b, *how) } else { "?".to_string() }
        };
        out.push((name.to_string(), v, *volatile));
    }
    out
}

/// Starts the sampler thread. Never installs, writes or calls anything in the game.
pub fn start(base: usize) {
    let spawned = std::thread::Builder::new().name("villain-wear-probe".into()).spawn(move || {
        let result = std::panic::catch_unwind(|| run(base));
        if result.is_err() {
            crate::log("probe: the sampler PANICKED and stopped (read-only; nothing in the game was changed)");
        }
    });
    if let Err(e) = spawned {
        crate::log(&format!("probe: not started ({e})"));
    }
}

fn run(base: usize) {
    crate::log("probe: READ-ONLY sampler running (experiment 1): no hooks, no writes, no game calls; ~10 samples a second, changes logged, volatile fields once a second");
    let first = sample(base);
    for (name, value, _) in &first {
        crate::log(&format!("probe: initial {name} = {value}"));
    }
    let mut prev = first;
    let mut lines = first_len(&prev);
    let (mut last_volatile, mut last_alive) = (Instant::now(), Instant::now());
    let mut samples = 0u64;
    loop {
        std::thread::sleep(Duration::from_millis(100));
        samples += 1;
        let cur = sample(base);
        let flush_volatile = last_volatile.elapsed() >= Duration::from_secs(1);
        for (p, c) in prev.iter().zip(cur.iter()) {
            if p.1 == c.1 || (c.2 && !flush_volatile) {
                continue;
            }
            if lines >= MAX_LINES {
                break;
            }
            crate::log(&format!("probe: {} {} -> {}", c.0, p.1, c.1));
            lines += 1;
        }
        if flush_volatile {
            last_volatile = Instant::now();
        }
        // a volatile field keeps its previous value until it is flushed, so its change is reported once a second
        let merged: Vec<(String, String, bool)> = prev
            .iter()
            .zip(cur.into_iter())
            .map(|(p, c)| if c.2 && !flush_volatile { (p.0.clone(), p.1.clone(), p.2) } else { c })
            .collect();
        prev = merged;
        if last_alive.elapsed() >= Duration::from_secs(10) {
            last_alive = Instant::now();
            crate::log(&format!("probe: alive, {samples} samples, {lines} lines"));
        }
        if lines >= MAX_LINES {
            crate::log("probe: log line limit reached, sampler stopped");
            return;
        }
    }
}

fn first_len(v: &[(String, String, bool)]) -> usize {
    v.len()
}
