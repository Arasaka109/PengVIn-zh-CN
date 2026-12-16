//! Noclip's camera-facing publisher and on-foot mover: moves the player figure in title memory
//! along the camera once per presented frame (avoiding `SET_ENTITY_COORDS_NO_OFFSET` deadlocks),
//! holding fall-ground state until landing. In a vehicle the script tick drives velocity instead.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use pengvin_mod::hooks::Memory;
use pengvin_mod::{Host, LogLevel};

use crate::state::NoclipShared;

const PLAYER_SLOT: usize = 0x74d_b168;
const PLAYER_TYPE: usize = 0x62f_7170;
const POSITION: usize = 0x70;
const SOURCE: usize = 0x38;
const SOURCE_PACKED: usize = 0x80;
const SOURCE_WORLD: usize = 0x90;
/// Physics body `[[figure + BODY_HOLDER] + BODY]`: frame counter and last-on-ground frame.
const BODY_HOLDER: usize = 0xd8;
const BODY: usize = 0xb0;
const BODY_FRAME: usize = 0x6b8;
const BODY_GROUND_FRAME: usize = 0x6d0;
/// Camera matrix: three rows of four floats, then packed position.
const CAMERA: usize = 0xa02_cf40;

/// After noclip on foot, hold fall state until the figure stands still this many steps (within 2 cm)
/// or at most `LANDING_MOST`.
const LANDED_STEPS: u32 = 30;
const LANDING_MOST: Duration = Duration::from_secs(10);
/// How often noclip polls for the next present and refreshes camera facing, and the fallback
/// ceiling when presents do not advance.
const NOCLIP_POLL: Duration = Duration::from_millis(2);
const NOCLIP_LONGEST: Duration = Duration::from_millis(50);

pub(crate) fn split(w: [f32; 3]) -> ([f32; 3], [i16; 2]) {
    let cell = [(w[0] / 32.0).trunc() as i16, (w[1] / 32.0).trunc() as i16];
    (
        [
            w[0] - f32::from(cell[0]) * 32.0,
            w[1] - f32::from(cell[1]) * 32.0,
            w[2],
        ],
        cell,
    )
}

pub(crate) fn cell(b: &[u8; 16]) -> [i16; 2] {
    let h = |i: usize| i16::from_le_bytes(b[i..i + 2].try_into().unwrap());
    [h(12), h(14)]
}

pub(crate) fn unpack(b: &[u8; 16]) -> [f32; 3] {
    let f = |i: usize| f32::from_le_bytes(b[i..i + 4].try_into().unwrap());
    let c = cell(b).map(f32::from);
    [f(0) + c[0] * 32.0, f(4) + c[1] * 32.0, f(8)]
}

pub(crate) fn pack(local: [f32; 3], cell: [i16; 2]) -> [u8; 16] {
    let mut b = [0u8; 16];
    for (i, l) in local.iter().enumerate() {
        b[4 * i..4 * i + 4].copy_from_slice(&l.to_le_bytes());
    }
    b[12..14].copy_from_slice(&cell[0].to_le_bytes());
    b[14..16].copy_from_slice(&cell[1].to_le_bytes());
    b
}

fn read<const N: usize>(mem: &Memory, at: usize) -> Option<[u8; N]> {
    let mut b = [0u8; N];
    mem.read(at, &mut b).then_some(b)
}

fn word(mem: &Memory, at: usize) -> Option<usize> {
    read::<8>(mem, at).map(|b| u64::from_le_bytes(b) as usize)
}

fn write_dwords(mem: &Memory, at: usize, from: &[u8]) {
    for (i, chunk) in from.as_chunks::<4>().0.iter().enumerate() {
        // SAFETY: guarded host memory write to verified title figure / physics body fields.
        unsafe {
            let _ = mem.write(at + 4 * i, chunk);
        }
    }
}

fn rows(mem: &Memory, at: usize) -> Option<[[f32; 3]; 3]> {
    let b = read::<48>(mem, at)?;
    let f = |i: usize| f32::from_le_bytes(b[i..i + 4].try_into().unwrap());
    Some([0, 16, 32].map(|r| [f(r), f(r + 4), f(r + 8)]))
}

fn figure(mem: &Memory, base: usize) -> Option<usize> {
    let fig = word(mem, base + PLAYER_SLOT)?;
    (fig > 0x10000 && word(mem, fig)? == base + PLAYER_TYPE).then_some(fig)
}

fn hold_on_ground(mem: &Memory, fig: usize) -> bool {
    let Some(body) = word(mem, fig + BODY_HOLDER)
        .filter(|&h| h > 0x10000)
        .and_then(|h| word(mem, h + BODY))
        .filter(|&b| b > 0x10000)
    else {
        return false;
    };
    let int = |at| read::<4>(mem, at).map(i32::from_le_bytes);
    let (Some(frame), Some(ground)) = (int(body + BODY_FRAME), int(body + BODY_GROUND_FRAME))
    else {
        return false;
    };
    if frame > 0 && (0..frame).contains(&ground) && frame - ground < 1_000_000 {
        write_dwords(mem, body + BODY_GROUND_FRAME, &frame.to_le_bytes());
        return true;
    }
    false
}

/// Writes `w` into the player figure and its backing source object, keeping ground-frame fresh.
fn place(mem: &Memory, fig: usize, w: [f32; 3]) -> bool {
    let (local, cell) = split(w);
    let packed = pack(local, cell);
    write_dwords(mem, fig + POSITION, &packed);
    let held = hold_on_ground(mem, fig);
    if let Some(source) = word(mem, fig + SOURCE).filter(|&s| s > 0x10000)
        && read::<16>(mem, source + SOURCE_PACKED).is_some()
    {
        let mut plain = [0u8; 12];
        for (i, v) in w.iter().enumerate() {
            plain[4 * i..4 * i + 4].copy_from_slice(&v.to_le_bytes());
        }
        write_dwords(mem, source + SOURCE_PACKED, &packed);
        write_dwords(mem, source + SOURCE_WORLD, &plain);
    }
    held
}

pub(crate) fn spawn(
    host: Host,
    shared: Arc<NoclipShared>,
    presents: Arc<AtomicU64>,
    tick_frame: Arc<AtomicU32>,
    stop: Arc<AtomicBool>,
) -> Option<JoinHandle<()>> {
    let base = host.title_base();
    if base == 0 {
        return None;
    }
    match thread::Builder::new()
        .name("cheat-menu-noclip".into())
        .spawn(move || run_worker(host, base, shared, presents, tick_frame, stop))
    {
        Ok(handle) => Some(handle),
        Err(why) => {
            host.log(
                LogLevel::Warn,
                &format!("noclip: worker thread could not start: {why}"),
            );
            None
        }
    }
}

fn current_frame(presents: &AtomicU64, tick_frame: &AtomicU32) -> u64 {
    let p = presents.load(Ordering::Relaxed);
    if p != 0 {
        p
    } else {
        u64::from(tick_frame.load(Ordering::Relaxed))
    }
}

fn run_worker(
    host: Host,
    base: usize,
    shared: Arc<NoclipShared>,
    presents: Arc<AtomicU64>,
    tick_frame: Arc<AtomicU32>,
    stop: Arc<AtomicBool>,
) {
    let mem = host.memory();
    let mut target = None::<([f32; 3], usize)>;
    let mut landing = None::<(Instant, f32, u32)>;
    let mut last = Instant::now();
    let mut frame = current_frame(&presents, &tick_frame);

    while !stop.load(Ordering::Acquire) {
        thread::sleep(NOCLIP_POLL);
        if stop.load(Ordering::Acquire) {
            break;
        }
        let now = Instant::now();
        let cur = current_frame(&presents, &tick_frame);
        if cur == frame && now.duration_since(last) < NOCLIP_LONGEST {
            continue;
        }
        frame = cur;
        let dt = now.duration_since(last).as_secs_f32().min(0.1);
        last = now;

        let facing = rows(&mem, base + CAMERA).map_or([0.0, 1.0, 0.0], |r| r[1]);
        shared.set_noclip_facing(facing);

        let Some(fig) = figure(&mem, base) else {
            (target, landing) = (None, None);
            continue;
        };

        // The script tick says the player is on foot once it froze the figure's physics.
        if !shared.noclip_on_foot() {
            if target.take().is_some() {
                landing = Some((now, f32::NAN, 0));
                host.log(
                    LogLevel::Info,
                    "noclip: off; holding fall until figure lands",
                );
            }
            if let Some((since, was, still)) = landing.as_mut() {
                hold_on_ground(&mem, fig);
                let z = read::<16>(&mem, fig + POSITION).map_or(*was, |b| unpack(&b)[2]);
                *still = if (z - *was).abs() < 0.02 {
                    *still + 1
                } else {
                    0
                };
                *was = z;
                if *still >= LANDED_STEPS || now.duration_since(*since) >= LANDING_MOST {
                    host.log(
                        LogLevel::Info,
                        &format!(
                            "noclip: fall released (z={z:.2}, landed={})",
                            *still >= LANDED_STEPS
                        ),
                    );
                    landing = None;
                }
            }
            continue;
        }

        landing = None;
        let at = match target.filter(|&(_, of)| of == fig) {
            Some((at, _)) => at,
            None => {
                let Some(at) = read::<16>(&mem, fig + POSITION).map(|b| unpack(&b)) else {
                    continue;
                };
                host.log(
                    LogLevel::Info,
                    &format!("noclip: engaged at ({:.2}, {:.2}, {:.2})", at[0], at[1], at[2]),
                );
                at
            }
        };
        let step = shared.noclip_motion(shared.noclip_input(), facing, dt);
        let next = [at[0] + step[0], at[1] + step[1], at[2] + step[2]];
        place(&mem, fig, next);
        target = Some((next, fig));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packed_cell_coordinates_round_trip_across_quadrants_and_boundaries() {
        let cases = [
            ("origin", [0.0_f32, 0.0, 0.0], [0_i16, 0]),
            ("positive cells", [723.04, 2385.31, 6.41], [22, 74]),
            ("negative cells", [-2860.3, -273.3, 5.0], [-89, -8]),
            ("exact 32m boundary", [64.0, -96.0, 12.5], [2, -3]),
        ];
        for (name, world, want_cell) in cases {
            let (local, got_cell) = split(world);
            assert_eq!(got_cell, want_cell, "case {name}: cell");
            assert!(
                local[0].abs() < 32.0 && local[1].abs() < 32.0,
                "case {name}: local in cell: {local:?}"
            );
            let packed = pack(local, got_cell);
            let unpacked = unpack(&packed);
            assert!(
                unpacked
                    .iter()
                    .zip(&world)
                    .all(|(a, b)| (a - b).abs() < 1e-4),
                "case {name}: unpacked {unpacked:?} != {world:?}"
            );
        }
    }
}
