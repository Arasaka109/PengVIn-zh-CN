use std::collections::VecDeque;

use smallvec::SmallVec;

use super::graph::{Access, QUEUES, Space};
use crate::um::Backing;
use crate::vk::ffi::pass::Units;

pub(super) const CROWDED: usize = 32;
const IDLE: u32 = 64;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Of {
    Writes,
    Reads,
    Wrote,
    Near,
}

pub(super) struct Late {
    pub queue: usize,
    pub units: Units,
    pub held: VecDeque<(u32, u64)>,
    pub known: usize,
}

pub(super) struct View {
    pub queue: usize,
    pub units: Units,
    pub class: u8,
    pub next: usize,
    pub turns: u64,
    pub late: Vec<Late>,
    pub join: Option<Access>,
    pub loose: Option<u32>,
    pub oldest: [u64; QUEUES],
}

impl View {
    pub(super) fn blank() -> Self {
        Self {
            queue: 0,
            units: Units::NONE,
            class: 0,
            next: 0,
            turns: 0,
            late: Vec::new(),
            join: None,
            loose: None,
            oldest: [u64::MAX; QUEUES],
        }
    }
}

#[derive(Default)]
pub(super) struct Log {
    held: Vec<Access>,
    gone: usize,
    pub views: Vec<View>,
}

impl Log {
    pub(super) fn push(&mut self, access: Access) {
        let known = |held: &Access| held.node == access.node && access.units.0 & !held.units.0 == 0;
        if !self.held.last().is_some_and(known) {
            self.held.push(access);
        }
    }

    pub(super) fn held(&self) -> &[Access] {
        &self.held
    }

    pub(super) fn end(&self) -> usize {
        self.gone + self.held.len()
    }

    pub(super) fn since(&self, next: usize) -> &[Access] {
        &self.held[next.max(self.gone) - self.gone..]
    }

    pub(super) fn view(&mut self, queue: usize, units: Units, class: u8) -> usize {
        let known = |view: &View| view.queue == queue && view.units == units && view.class == class;
        self.views.iter().position(known).unwrap_or_else(|| {
            self.views.push(View { queue, units, class, ..View::blank() });
            self.views.len() - 1
        })
    }

    fn tidy(&mut self, live: &impl Fn(u32) -> bool) {
        let gone = self.held.iter().take_while(|access| !live(access.node)).count();
        self.held.drain(..gone);
        self.gone += gone;
        for late in self.views.iter_mut().flat_map(|view| &mut view.late) {
            while late.held.front().is_some_and(|&(node, _)| !live(node)) {
                late.held.pop_front();
                late.known = late.known.saturating_sub(1);
            }
        }
    }
}

pub(super) struct Area {
    pub space: Space,
    pub start: u64,
    pub end: u64,
    pub tracks: bool,
    pub made: bool,
    logs: [Log; 4],
    idle: u32,
}

impl Area {
    pub(super) fn log(&mut self, of: Of) -> &mut Log {
        &mut self.logs[of as usize]
    }

    pub(super) fn held(&self, of: Of) -> &[Access] {
        self.logs[of as usize].held()
    }
}

struct Spot {
    space: Space,
    start: u64,
    end: u64,
    reach: u64,
    at: usize,
}

#[derive(Default)]
pub(super) struct Areas {
    pub all: Vec<Area>,
    spots: Vec<Spot>,
}

impl Areas {
    pub(super) fn exact(&mut self, space: Space, start: u64, end: u64) -> Option<usize> {
        let spot = self.spots.binary_search_by(|spot| (spot.space, spot.start, spot.end).cmp(&(space, start, end))).ok()?;
        let at = self.spots[spot].at;
        self.all[at].idle = 0;
        Some(at)
    }

    pub(super) fn add(&mut self, space: Space, start: u64, end: u64) -> usize {
        let at = self.all.len();
        self.all.push(Area { space, start, end, tracks: false, made: false, logs: Default::default(), idle: 0 });
        let spot = self.spots.partition_point(|spot| (spot.space, spot.start, spot.end) < (space, start, end));
        self.spots.insert(spot, Spot { space, start, end, reach: end, at });
        self.stretch(spot);
        at
    }

    pub(super) fn meeting(&self, space: Space, start: u64, end: u64) -> SmallVec<[usize; 16]> {
        let before = self.spots.partition_point(|spot| (spot.space, spot.start) < (space, end));
        let near = self.spots[..before].iter().rev().take_while(|spot| spot.space == space && spot.reach > start);
        let mut found: SmallVec<[usize; 16]> = near.filter(|spot| spot.end > start).map(|spot| spot.at).collect();
        found.sort_unstable();
        found
    }

    fn stretch(&mut self, from: usize) {
        for at in from..self.spots.len() {
            let held = at.checked_sub(1).map(|at| &self.spots[at]).filter(|held| held.space == self.spots[at].space);
            self.spots[at].reach = held.map_or(0, |held| held.reach).max(self.spots[at].end);
        }
    }

    pub(super) fn tidy(&mut self, live: impl Fn(u32) -> bool) {
        let held = self.all.len();
        self.all.retain_mut(|area| {
            area.logs.iter_mut().for_each(|log| log.tidy(&live));
            if area.tracks && area.held(Of::Wrote).is_empty() {
                area.tracks = false;
                *area.log(Of::Near) = Log::default();
            }
            area.idle += 1;
            area.idle < IDLE || !area.held(Of::Reads).is_empty() || !area.held(Of::Wrote).is_empty()
        });
        if self.all.len() == held {
            return;
        }
        let spots = self.all.iter().enumerate();
        self.spots = spots.map(|(at, area)| Spot { space: area.space, start: area.start, end: area.end, reach: 0, at }).collect();
        self.spots.sort_unstable_by_key(|spot| (spot.space, spot.start, spot.end));
        self.stretch(0);
    }
}

#[derive(Default)]
pub(super) struct Anywhere {
    pub writes: Log,
    pub reads: Log,
    pub wrote: Log,
}

impl Anywhere {
    pub(super) fn tidy(&mut self, live: &impl Fn(u32) -> bool) {
        [&mut self.writes, &mut self.reads, &mut self.wrote].into_iter().for_each(|log| log.tidy(live));
    }
}

const PAGE: u32 = 16;
const BLOCK: u32 = 6;
const PAGES: usize = 1 << 14;
const BLOCKS: usize = 1 << 9;
const TERM: u32 = 1 << 13;

fn hashed(space: Space, at: u64, words: usize) -> (usize, u64) {
    let named = match space {
        None => 0,
        Some(Backing::Pool(pool)) => 1 | u64::from(pool) << 1,
        Some(Backing::Redirect(memory)) => !memory,
        Some(Backing::Place) => 2,
    };
    let hash = (at ^ named.wrapping_mul(0xd6e8_feb8_6659_fd93)).wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 32;
    ((hash >> 6) as usize & (words - 1), 1 << (hash & 63))
}

struct Bits([Vec<u64>; 2]);

impl Bits {
    fn new(words: usize) -> Self {
        Self([vec![0; words], vec![0; words]])
    }

    fn has(&self, space: Space, at: u64) -> bool {
        let (word, bit) = hashed(space, at, self.0[0].len());
        (self.0[0][word] | self.0[1][word]) & bit != 0
    }

    fn put(&mut self, space: Space, at: u64) -> bool {
        let (word, bit) = hashed(space, at, self.0[0].len());
        let known = (self.0[0][word] | self.0[1][word]) & bit != 0;
        self.0[0][word] |= bit;
        !known
    }

    fn turn(&mut self) {
        self.0.swap(0, 1);
        self.0[0].fill(0);
    }
}

pub(super) struct Made {
    pages: Bits,
    some: Bits,
    full: Bits,
    young: [Bits; 3],
    until: u32,
    windows: u32,
    version: u32,
}

impl Default for Made {
    fn default() -> Self {
        Self {
            pages: Bits::new(PAGES),
            some: Bits::new(BLOCKS),
            full: Bits::new(BLOCKS),
            young: [Bits::new(PAGES), Bits::new(BLOCKS), Bits::new(BLOCKS)],
            until: 0,
            windows: 0,
            version: 1,
        }
    }
}

impl Made {
    pub(super) fn any(&self, space: Space, start: u64, end: u64) -> bool {
        let (first, last) = (start >> PAGE, (end - 1) >> PAGE);
        (first >> BLOCK..=last >> BLOCK).any(|block| {
            self.full.has(space, block)
                || self.some.has(space, block) && (first.max(block << BLOCK)..=last.min((block << BLOCK) + (1 << BLOCK) - 1)).any(|page| self.pages.has(space, page))
        })
    }

    pub(super) fn note(&mut self, space: Space, start: u64, end: u64) -> bool {
        let (first, last) = (start >> PAGE, (end - 1) >> PAGE);
        let [pages, some, full] = &mut self.young;
        let (mut fresh, mut young) = (false, false);
        for block in first >> BLOCK..=last >> BLOCK {
            let (from, to) = (block << BLOCK, (block << BLOCK) + (1 << BLOCK) - 1);
            young |= full.has(space, block);
            if first <= from && to <= last && last - first >= 2 << BLOCK {
                young |= some.has(space, block);
                if self.full.put(space, block) {
                    full.put(space, block);
                    fresh = true;
                }
                continue;
            }
            self.some.put(space, block);
            for page in first.max(from)..=last.min(to) {
                young |= pages.has(space, page);
                if self.pages.put(space, page) {
                    pages.put(space, page);
                    some.put(space, block);
                    fresh = true;
                }
            }
        }
        self.version = self.version.wrapping_add(u32::from(fresh)).max(1);
        fresh || young
    }

    pub(super) fn version(&self) -> u32 {
        self.version
    }

    pub(super) fn turn(&mut self, live: u32, next: u32) {
        if live.wrapping_sub(self.until) as i32 >= 0 {
            self.young.iter_mut().for_each(Bits::turn);
            self.until = next;
        }
        self.windows += 1;
        if self.windows.is_multiple_of(TERM) {
            [&mut self.pages, &mut self.some, &mut self.full].into_iter().for_each(Bits::turn);
        }
    }
}
