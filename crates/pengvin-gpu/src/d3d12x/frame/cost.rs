use std::collections::VecDeque;

use pengvin_core::gpu::nvidia::{Plan, Rates};

use super::super::sync::{LANES, Points};
use super::clock::{self, Clock, Keys};
use super::pass::{Kind, Pass};

pub(super) const CROSS: u64 = 4_000;
pub(super) const BUBBLE: u64 = 12_000;
pub(super) const ASIDE: u64 = 60_000;
pub(super) const TIMELINE: u64 = 40_000;

const UNKNOWN: u64 = 24;
const EVEN: u64 = 256;
const SURE: u64 = 200_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Load {
    Issue,
    Memory,
    Textures,
    Raster,
    Rays,
    Matrices,
    Serial,
    Unknown,
}

impl Load {
    fn of(rates: &Rates) -> Self {
        let held = [
            (rates.issue_ns, Self::Issue),
            (rates.vram_ns, Self::Memory),
            (rates.texture_ns, Self::Textures),
            (rates.raster_ns.unwrap_or(0), Self::Raster),
            (rates.traversal_ns, Self::Rays),
            (rates.matrix_ns, Self::Matrices),
            (rates.serial_ns, Self::Serial),
        ];
        held.into_iter().max_by_key(|&(ns, _)| ns).filter(|&(ns, _)| ns != 0).map_or(Self::Unknown, |(_, load)| load)
    }
}

pub(super) struct Cost {
    pub ns: u64,
    pub guess: u64,
    pub keys: Keys,
    pub load: Load,
}

#[derive(Clone, Copy)]
pub(super) struct Costs<'a> {
    pub card: &'a Plan,
    pub clock: &'a Clock,
}

#[derive(Clone, Copy)]
pub(super) struct Guess {
    pub ns: u64,
    keys: Keys,
    load: Load,
}

impl Guess {
    pub(super) const NONE: Self = Self { ns: 500, keys: [0; 2], load: Load::Unknown };

    pub(super) fn of(card: &Plan, pass: &Pass) -> Self {
        let least = match pass.kind {
            Kind::Draws => 4_000,
            Kind::Build => 40_000,
            Kind::Compute | Kind::Copy | Kind::Clear => 1_500,
            Kind::Wall => return Self::NONE,
        };
        let rates = card.rates(&pass.work);
        let load = Load::of(&rates);
        let guess = match load {
            Load::Unknown => card.budget_ns(pass.family) / UNKNOWN,
            _ => rates.longest(),
        };
        Self { ns: guess.max(least), keys: clock::keys(pass), load }
    }

    pub(super) fn with(self, other: Self) -> Self {
        let keys = if self.keys[0] == other.keys[0] { self.keys } else { [self.keys[1]; 2] };
        let load = if other.ns > self.ns { other.load } else { self.load };
        Self { ns: self.ns + other.ns, keys, load }
    }
}

impl Costs<'_> {
    pub(super) fn of(self, pass: &Pass) -> Cost {
        self.told(&Guess::of(self.card, pass))
    }

    pub(super) fn told(self, &Guess { ns: guess, keys, load }: &Guess) -> Cost {
        let ns = if keys == [0; 2] { guess } else { self.clock.ns(guess, keys) };
        Cost { ns, guess, keys, load }
    }
}

pub(super) fn moved_ns(card: &Plan, bytes: u64) -> u64 {
    (u128::from(bytes) * 1_000_000_000 / u128::from(card.bandwidth_bps.max(1))) as u64
}

struct Flight {
    lane: usize,
    value: u64,
    ns: u64,
}

pub(super) struct Flights {
    sent: VecDeque<Flight>,
    began: [u64; LANES],
    pace: u64,
    ready: u64,
}

impl Default for Flights {
    fn default() -> Self {
        Self { sent: VecDeque::new(), began: [0; LANES], pace: 2 * EVEN, ready: 400_000 }
    }
}

impl Flights {
    pub(super) fn sent(&mut self, lane: usize, value: u64, ns: u64, now: u64) {
        if !self.sent.iter().any(|flight| flight.lane == lane) {
            self.began[lane] = now;
        }
        self.sent.push_back(Flight { lane, value, ns });
    }

    pub(super) fn prepared(&mut self, took: u64) {
        self.ready = ((self.ready * 3 + took) / 4).clamp(100_000, 3_000_000);
    }

    pub(super) fn look(&mut self, now: u64, reached: &Points) {
        for (lane, (&reached, began)) in reached.iter().zip(&mut self.began).enumerate() {
            let mut ended = 0;
            let mut left = false;
            self.sent.retain(|flight| {
                if flight.lane != lane {
                    return true;
                }
                let over = flight.value <= reached;
                if over { ended += flight.ns } else { left = true }
                !over
            });
            if ended == 0 {
                continue;
            }
            let took = now.saturating_sub(*began);
            if left && ended >= SURE {
                let pace = (took * EVEN / ended).clamp(EVEN / 4, EVEN * 16);
                self.pace = (self.pace * 7 + pace) / 8;
            }
            *began = now;
        }
    }

    pub(super) fn spare(&mut self, now: u64, reached: &Points, lanes: &[usize]) -> u64 {
        self.look(now, reached);
        let ahead = lanes.iter().map(|&lane| self.ahead(lane, now)).min().unwrap_or(0);
        (ahead * self.pace / EVEN).saturating_sub(self.ready)
    }

    pub(super) fn ahead(&self, lane: usize, now: u64) -> u64 {
        let ns: u64 = self.sent.iter().filter(|flight| flight.lane == lane).map(|flight| flight.ns).sum();
        ns.saturating_sub(now.saturating_sub(self.began[lane]) * EVEN / self.pace.max(1))
    }
}
