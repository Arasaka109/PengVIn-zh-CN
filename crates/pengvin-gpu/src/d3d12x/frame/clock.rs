use std::collections::HashMap;
use std::hash::BuildHasherDefault;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use smallvec::SmallVec;

use super::super::backend::{VK_PIPELINE_STAGE_2_ALL_COMMANDS_BIT, VK_QUERY_TYPE_TIMESTAMP, VkBackend};
use super::super::pass_time;
use super::super::slot_map::FastHasher;
use super::super::sync::{GRAPHICS, Points};
use super::graph::Frame;
use super::pass::{Kind, Pass};
use super::schedule::Sheet;
use crate::vk::ffi::{VkCommandBuffer, VkQueryPool};

const PAIRS: u32 = 256;
const EVEN: u64 = 1024;
const SURE: u8 = 3;
const LEARNING: usize = 8;
const STEADY: usize = 1;
const BETWEEN: u64 = 8;
const SHORTEST: u64 = 500;
const FAMILY: u64 = 1 << 32;

static PACE: AtomicU64 = AtomicU64::new(EVEN / 4);

pub(super) type Keys = [u64; 2];
pub(super) type Picked = SmallVec<[(u32, u32); LEARNING]>;

pub(super) fn paced(guess: u64) -> u64 {
    (guess.saturating_mul(PACE.load(Relaxed)) / EVEN).max(SHORTEST)
}

pub(super) fn keys(pass: &Pass) -> Keys {
    if pass.kind == Kind::Wall {
        return [0; 2];
    }
    let kind = (pass.kind as u64 + 1) << 40;
    let family = kind | FAMILY | pass.family as u64;
    [pass.program.map_or(family, |program| kind | program & (FAMILY - 1)), family]
}

struct Learned {
    rate: u64,
    seen: u8,
    asked: u64,
}

struct Sample {
    pair: u32,
    keys: Keys,
    guess: u64,
    lane: usize,
    value: u64,
}

#[derive(Default)]
pub(super) struct Clock {
    pool: Option<Option<VkQueryPool>>,
    free: Vec<u32>,
    out: Vec<Sample>,
    rates: HashMap<u64, Learned, BuildHasherDefault<FastHasher<16>>>,
    frame: u64,
    spent: usize,
}

fn open(vk: &VkBackend) -> Option<VkQueryPool> {
    let graphics = vk.lane_family(GRAPHICS);
    if !vk.ctx.host_query_reset || !vk.supports_clock_query(graphics) {
        return None;
    }
    vk.create_query_pool(VK_QUERY_TYPE_TIMESTAMP, 2 * PAIRS, 0)
}

impl Clock {
    pub(super) fn ns(&self, guess: u64, keys: Keys) -> u64 {
        let rate = keys.iter().filter_map(|key| self.rates.get(key)).find(|held| held.seen != 0).map_or(EVEN, |held| held.rate);
        (guess.saturating_mul(rate) / EVEN).max(SHORTEST)
    }

    pub(super) fn pool(&self) -> Option<VkQueryPool> {
        self.pool.flatten()
    }

    fn learn(&mut self, key: u64, rate: u64, slow: u64) {
        let held = self.rates.entry(key).or_insert(Learned { rate, seen: 0, asked: 0 });
        let weight = match held.seen {
            0 => 1,
            seen if seen < SURE || rate < held.rate => slow / 4,
            _ => slow,
        };
        held.rate = (held.rate * (weight - 1) + rate) / weight;
        held.seen = held.seen.saturating_add(1);
    }

    pub(super) fn give(&mut self, vk: &VkBackend, pair: u32) {
        if let Some(pool) = self.pool() {
            unsafe { (vk.fns.reset_query_pool)(vk.device, pool, 2 * pair, 2) };
            self.free.push(pair);
        }
    }

    pub(super) fn read(&mut self, vk: &VkBackend, reached: &Points) {
        let Some(pool) = self.pool() else { return };
        let (over, out): (Vec<Sample>, Vec<Sample>) =
            std::mem::take(&mut self.out).into_iter().partition(|sample| reached[sample.lane] >= sample.value);
        self.out = out;
        for Sample { pair, keys, guess, lane, .. } in over {
            if let Some([began, ended]) = vk.query_results(pool, 2 * pair)
                && ended > began
            {
                let took = ((ended - began) as f64 * vk.timestamps(lane).0) as u64;
                let took = if lane == GRAPHICS { took } else { took * 8 / 9 };
                let rate = (took * EVEN / guess.max(1)).clamp(EVEN / 64, EVEN * 64);
                PACE.store((PACE.load(Relaxed) * 63 + rate).div_ceil(64), Relaxed);
                self.learn(keys[0], rate, 8);
                if keys[1] != keys[0] {
                    self.learn(keys[1], rate, 32);
                }
            }
            self.give(vk, pair);
        }
    }

    pub(super) fn pick(&mut self, vk: &VkBackend, frame: &Frame, sheets: &[Sheet]) -> Picked {
        let now = crate::frame::current();
        if self.frame != now {
            (self.frame, self.spent) = (now, 0);
        }
        if self.spent >= LEARNING || pass_time::active() || self.pool.is_some_and(|pool| pool.is_none()) {
            return Picked::new();
        }
        if self.pool.is_none() {
            self.pool = Some(open(vk));
            self.free = if self.pool().is_some() { (0..PAIRS).rev().collect() } else { Vec::new() };
        }
        let again = self.spent < STEADY && now.is_multiple_of(BETWEEN);
        let mut found: Vec<(u8, u64, u64, u32)> = Vec::new();
        for sheet in sheets.iter().filter(|sheet| vk.timestamps(sheet.lane).1) {
            for turn in sheet.turns.iter().skip(1).filter(|turn| !turn.crosses) {
                let Some(node) = frame.node(turn.node).filter(|node| node.keys[0] != 0) else { continue };
                let (seen, asked) = self.rates.get(&node.keys[0]).map_or((0, 0), |held| (held.seen.min(SURE), held.asked));
                if seen < SURE && asked != now || again {
                    found.push((seen, asked, node.keys[0], turn.node));
                }
            }
        }
        found.sort_unstable();
        found.dedup_by_key(|&mut (_, _, key, _)| key);
        let mut picked = Picked::new();
        for (seen, _, key, node) in found {
            if self.spent >= if seen < SURE { LEARNING } else { STEADY } {
                break;
            }
            let Some(pair) = self.free.pop() else { break };
            self.rates.entry(key).or_insert(Learned { rate: EVEN, seen: 0, asked: 0 }).asked = now;
            self.spent += 1;
            picked.push((node, pair));
        }
        picked
    }

    pub(super) fn sent(&mut self, frame: &Frame, node: u32, pair: u32, lane: usize, value: u64) {
        let (keys, guess) = frame.node(node).map_or(([0; 2], 1), |node| (node.keys, node.guess));
        self.out.push(Sample { pair, keys, guess, lane, value });
    }
}

#[derive(Clone, Copy)]
pub(super) struct Stamps<'a> {
    pub pool: Option<VkQueryPool>,
    pub picked: &'a [(u32, u32)],
}

impl Stamps<'_> {
    pub(super) fn of(self, node: u32) -> Option<(VkQueryPool, u32)> {
        let pair = self.picked.iter().find(|(held, _)| *held == node)?.1;
        Some((self.pool?, 2 * pair))
    }
}

pub(super) fn stamp(vk: &VkBackend, cmd: VkCommandBuffer, (pool, at): (VkQueryPool, u32)) {
    vk.write_timestamp(cmd, VK_PIPELINE_STAGE_2_ALL_COMMANDS_BIT, pool, at);
}
