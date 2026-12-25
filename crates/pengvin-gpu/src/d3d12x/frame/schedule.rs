use pengvin_core::gpu::nvidia::Plan;
use smallvec::SmallVec;

use super::super::sync::{GRAPHICS, LANES};
use super::cost::{self, Load};
use super::graph::{EVERY, Edge, Frame, Node, What, after, before, both, each, within};
use super::pass::Kind;
use crate::vk::ffi::VkSemaphore;
use crate::vk::ffi::pass::{Stale, Units, VkPassWaitPENGVIN};

const UNITS: usize = 9;
const KINDS: usize = 5;
const NOWHERE: u32 = u32::MAX;
const RASTER: Units = Units(Units::COLOR.0 | Units::DEPTH.0);
const MOST_WAITS: usize = 8;
const LOOKED: usize = 64;
const SLIP: u64 = 600_000;
const LONGEST: u64 = 1_500_000;
const EARLY: u64 = 20_000;
const SOONER: u64 = 50_000;
const BLOCK: u64 = 40_000;
const HELD: u64 = 200_000;
const SHADES: Units = Units(Units::GEOMETRY.0 | Units::PIXEL.0 | Units::COLOR.0 | Units::DEPTH.0);

pub(super) struct Lanes {
    pub beside: Option<usize>,
    pub apart: bool,
    pub passes: bool,
    pub families: [u32; LANES],
    pub ahead: [u64; LANES],
    pub guard: [bool; LANES],
}

impl Lanes {
    pub(super) fn first(&self, sheets: &[Sheet]) -> usize {
        let own = sheets.first().map_or(GRAPHICS, |sheet| sheet.lane);
        let other = match self.beside {
            Some(beside) if own == GRAPHICS => beside,
            Some(beside) if own == beside => GRAPHICS,
            _ => own,
        };
        if self.ahead[other] + SOONER < self.ahead[own] { other } else { own }
    }

    pub(super) fn seat(&self, node: &Node) -> usize {
        let home = usize::from(node.home);
        match node.what {
            What::Whole(_) | What::Staged(_) => home,
            _ if home == GRAPHICS || self.apart => home,
            _ => self.beside.unwrap_or(GRAPHICS),
        }
    }
}

pub(super) struct Turn {
    pub node: u32,
    pub guard: Option<(Units, Units, Stale)>,
    pub show: bool,
    pub crosses: bool,
    pub waits: SmallVec<[VkPassWaitPENGVIN; 4]>,
    pub later: Units,
    pub queues: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Reason {
    Sheet(usize),
    Lane(usize, u64),
    Point(VkSemaphore, u64),
}

pub(super) struct Told {
    pub after: usize,
    pub index: u32,
    pub node: u32,
}

#[derive(Default)]
pub(super) struct Sheet {
    pub lane: usize,
    pub turns: Vec<Turn>,
    pub reasons: SmallVec<[Reason; 2]>,
    pub signals: SmallVec<[Told; 2]>,
    pub ns: u64,
    copies: bool,
}

struct Order {
    first: usize,
    turns: Vec<(u32, usize)>,
}

fn rank(frame: &Frame, first: usize, next: &[SmallVec<[u32; 4]>], topo: &[u32]) -> Vec<u64> {
    let mut rank = vec![0u64; next.len()];
    for &at in topo.iter().rev() {
        let later = next[at as usize].iter().map(|&next| rank[next as usize]).max().unwrap_or(0);
        rank[at as usize] = later + frame.nodes[first + at as usize].ns;
    }
    rank
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Engine {
    Draws,
    Compute,
    Copies,
}

impl Engine {
    fn of(node: &Node) -> Option<Self> {
        match node.kind {
            Kind::Wall => None,
            _ if node.units.meets(SHADES) => Some(Self::Draws),
            _ if node.units.meets(Units::COMPUTE.with(Units::BUILD)) => Some(Self::Compute),
            _ => Some(Self::Copies),
        }
    }
}

struct Desk<'a> {
    frame: &'a Frame,
    card: &'a Plan,
    lanes: &'a Lanes,
    first: usize,
    rank: Vec<u64>,
    chain: Vec<u64>,
    due: Vec<u64>,
    seq: Vec<u32>,
    lane: Vec<usize>,
    ends: Vec<u64>,
    marks: Vec<u64>,
    place: Vec<u32>,
    clock: [u64; LANES],
    moved: [u64; LANES],
    placed: [u32; LANES],
    drawn: u64,
    spent: u64,
    queued: Vec<u64>,
    engine: Option<Engine>,
    load: [Load; LANES],
    block: Option<usize>,
}

impl Desk<'_> {
    fn node(&self, at: u32) -> &Node {
        &self.frame.nodes[self.first + at as usize]
    }

    fn near(&self, id: u32) -> Option<usize> {
        self.frame.index(id)?.checked_sub(self.first)
    }

    fn beside(&self, at: u32, lane: usize) -> bool {
        let node = self.node(at);
        if self.lanes.seat(node) == lane {
            return !node.free || self.queued[usize::from(node.queue)] >= 2 * cost::ASIDE;
        }
        if !node.free {
            return false;
        }
        let carried = || {
            let mut preds = node.before.iter().filter_map(|edge| self.near(edge.node)).filter(|&at| self.lane[at] < LANES).peekable();
            preds.peek().is_some() && preds.all(|at| self.lane[at] == lane)
        };
        self.drawn > node.ns / 4 && (node.ns >= cost::ASIDE || node.ns >= cost::ASIDE / 4 && carried())
    }

    fn switches(&self, node: &Node, lane: usize) -> bool {
        lane == GRAPHICS && Engine::of(node).zip(self.engine).is_some_and(|(next, last)| next != last)
    }

    fn crowds(&self, node: &Node, lane: usize) -> bool {
        let other = if lane == GRAPHICS { self.lanes.beside } else { Some(GRAPHICS) };
        node.load != Load::Unknown && other.is_some_and(|other| self.clock[other] > self.clock[lane] && self.load[other] == node.load)
    }

    fn berth(&self, small: &[u32], own: &[u32], beside: usize) -> usize {
        let least = if self.lanes.passes { BLOCK } else { 4 * cost::TIMELINE };
        let ns: u64 = small.iter().map(|&at| self.chain[at as usize]).sum();
        let idle = own.is_empty() && self.clock[GRAPHICS] <= self.clock[beside];
        let near = self.clock[beside] <= self.clock[GRAPHICS] + SLIP;
        if !idle && near && ns >= least && self.drawn > ns / 4 { beside } else { GRAPHICS }
    }

    fn called(&self, small: &[u32], own: &[u32], beside: usize) -> bool {
        let top = |of: &[u32]| of.iter().map(|&at| self.rank[at as usize]).max().unwrap_or(0);
        let oldest = small.iter().map(|&at| self.due[at as usize]).min().unwrap_or(0);
        own.is_empty()
            || top(small) >= top(own)
            || self.spent > oldest + HELD
            || self.clock[beside] <= self.clock[GRAPHICS] && self.berth(small, own, beside) == beside
    }

    fn score(&self, at: u32, lane: usize) -> i64 {
        let node = self.node(at);
        let cache = self.card.l2_bytes / 2;
        let hot = |near: usize| self.lane[near] == lane && self.moved[lane] - self.marks[near] <= cache;
        let mut shared = 0u64;
        let mut stalls = false;
        for edge in &node.before {
            let Some(near) = self.near(edge.node) else { continue };
            if hot(near) {
                shared = shared.saturating_add(edge.bytes);
            }
            stalls |= edge.wait && self.lane[near] == lane && self.placed[lane] - self.place[near] < 2;
        }
        for &(kin, bytes) in &node.kin {
            if self.near(kin).is_some_and(hot) {
                shared = shared.saturating_add(bytes);
            }
        }
        let mut score = cost::moved_ns(self.card, shared.min(cache)) as i64;
        if stalls || self.switches(node, lane) {
            score -= cost::BUBBLE as i64;
        }
        if self.crowds(node, lane) {
            score -= (node.ns / 4).min(cost::ASIDE) as i64;
        }
        if node.kind == Kind::Draws && node.made.meets(Units::DEPTH) && !node.made.meets(Units::COLOR) {
            score += EARLY as i64;
        }
        score
    }

    fn best(&self, ready: &[u32], lane: usize) -> u32 {
        let oldest = *ready.iter().min_by_key(|&&at| self.seq[at as usize]).unwrap();
        if self.spent > self.due[oldest as usize] + SLIP {
            return oldest;
        }
        let top = ready.iter().map(|&at| self.rank[at as usize]).max().unwrap_or(0);
        let least = top.saturating_sub(top / 8 + 50_000);
        let mut near: SmallVec<[u32; LOOKED]> = ready.iter().copied().filter(|&at| self.rank[at as usize] >= least).collect();
        if near.len() > LOOKED {
            near.sort_unstable_by_key(|&at| self.seq[at as usize]);
            near.truncate(LOOKED);
        }
        near.into_iter().max_by_key(|&at| (self.score(at, lane), std::cmp::Reverse(self.seq[at as usize]))).unwrap()
    }

    fn choose(&mut self, ready: &[u32]) -> (u32, usize) {
        for &at in ready {
            let node = self.node(at);
            if let What::Signal(_) = node.what {
                let last = node.before.iter().filter_map(|edge| self.near(edge.node)).max_by_key(|&near| self.ends[near]);
                let lane = last.map_or(LANES, |near| self.lane[near]);
                return (at, if lane < LANES { lane } else { self.lanes.seat(node) });
            }
            let seat = self.lanes.seat(node);
            if seat != GRAPHICS && Some(seat) != self.lanes.beside {
                return (at, seat);
            }
        }
        let Some(beside) = self.lanes.beside else { return (self.best(ready, GRAPHICS), GRAPHICS) };
        let (aside, rest): (SmallVec<[u32; 32]>, SmallVec<[u32; 32]>) = ready.iter().copied().partition(|&at| self.beside(at, beside));
        let (small, own): (SmallVec<[u32; 32]>, SmallVec<[u32; 32]>) =
            rest.into_iter().partition(|&at| self.node(at).free && self.node(at).kind == Kind::Compute);
        if small.is_empty() || self.block == Some(beside) && self.clock[beside] > self.clock[GRAPHICS] + SLIP {
            self.block = None;
        }
        if !small.is_empty() && self.block.is_none() && self.called(&small, &own, beside) {
            self.block = Some(self.berth(&small, &own, beside));
        }
        if let Some(lane) = self.block {
            return (self.best(&small, lane), lane);
        }
        if own.is_empty() || !aside.is_empty() && self.clock[beside] <= self.clock[GRAPHICS] {
            let fixed = aside.iter().any(|&at| !self.node(at).free);
            if fixed || self.clock[beside] <= self.clock[GRAPHICS] + SLIP {
                return (self.best(&aside, beside), beside);
            }
            return (self.best(&aside, GRAPHICS), GRAPHICS);
        }
        (self.best(&own, GRAPHICS), GRAPHICS)
    }

    fn put(&mut self, at: u32, lane: usize) {
        let (ns, bytes, draws, engine, load, turned) = {
            let node = self.node(at);
            let shared = if self.crowds(node, lane) { node.ns / 4 } else { 0 };
            let slower = if lane == GRAPHICS { 0 } else { node.ns / 8 };
            let turned = if self.switches(node, lane) { cost::BUBBLE } else { 0 };
            (node.ns + slower + shared, node.bytes, node.kind == Kind::Draws, Engine::of(node), node.load, turned)
        };
        let ready = self
            .node(at)
            .before
            .iter()
            .filter(|edge| edge.wait)
            .filter_map(|edge| self.near(edge.node))
            .map(|near| self.ends[near] + if self.lane[near] == lane { 0 } else if self.lanes.passes { cost::CROSS } else { cost::TIMELINE })
            .max()
            .unwrap_or(0);
        let start = (self.clock[lane] + turned).max(ready);
        self.ends[at as usize] = start + ns;
        self.clock[lane] = start + ns;
        self.moved[lane] = self.moved[lane].saturating_add(bytes);
        self.marks[at as usize] = self.moved[lane];
        self.place[at as usize] = self.placed[lane];
        self.placed[lane] += 1;
        self.lane[at as usize] = lane;
        self.spent += ns;
        self.load[lane] = load;
        if lane == GRAPHICS {
            self.engine = engine.or(self.engine);
        }
        if draws {
            self.drawn = self.drawn.saturating_sub(ns);
        }
    }

    fn pass_through(&mut self, at: u32) {
        let last = self.node(at).before.iter().filter_map(|edge| self.near(edge.node)).max_by_key(|&near| self.ends[near]);
        if let Some(near) = last {
            self.ends[at as usize] = self.ends[near];
            self.lane[at as usize] = self.lane[near];
            self.marks[at as usize] = self.marks[near];
            self.place[at as usize] = self.place[near];
        }
    }
}

fn arrange(frame: &Frame, card: &Plan, lanes: &Lanes) -> Order {
    let first = frame.first.wrapping_sub(frame.base) as usize;
    let count = frame.nodes.len() - first;
    let gone = |at: usize| matches!(frame.nodes[first + at].what, What::Merged(_));
    let mut next: Vec<SmallVec<[u32; 4]>> = vec![SmallVec::new(); count];
    let mut left = vec![0u32; count];
    for at in (0..count).filter(|&at| !gone(at)) {
        for edge in &frame.nodes[first + at].before {
            if let Some(near) = frame.index(edge.node).and_then(|near| near.checked_sub(first)) {
                next[near].push(at as u32);
                left[at] += 1;
            }
        }
    }
    let total = (0..count).filter(|&at| !gone(at)).count();
    let mut waiting = left.clone();
    let mut topo: Vec<u32> = (0..count).filter(|&at| !gone(at) && left[at] == 0).map(|at| at as u32).collect();
    let mut at = 0;
    while let Some(&now) = topo.get(at) {
        at += 1;
        for &later in &next[now as usize] {
            waiting[later as usize] -= 1;
            if waiting[later as usize] == 0 {
                topo.push(later);
            }
        }
    }
    let mut due = vec![0u64; count];
    let mut seq = vec![0u32; count];
    let mut queued = vec![0u64; usize::from(u8::MAX) + 1];
    let (mut spent, mut drawn) = (0u64, 0u64);
    let mut given: Vec<u32> = topo.clone();
    given.sort_unstable_by_key(|&at| (frame.nodes[first + at as usize].turn, at));
    for (turn, &at) in given.iter().enumerate() {
        let node = &frame.nodes[first + at as usize];
        (due[at as usize], seq[at as usize]) = (spent, turn as u32);
        spent += node.ns;
        queued[usize::from(node.queue)] += node.ns;
        if node.kind == Kind::Draws {
            drawn += node.ns;
        }
    }
    let mut chain = vec![0u64; count];
    for &at in topo.iter().rev() {
        let node = &frame.nodes[first + at as usize];
        let met = matches!(node.what, What::Meet);
        if met || node.free && node.kind == Kind::Compute {
            let later = next[at as usize].iter().map(|&next| chain[next as usize]).max().unwrap_or(0);
            chain[at as usize] = later + if met { 0 } else { node.ns };
        }
    }
    let mut desk = Desk {
        frame,
        card,
        lanes,
        first,
        rank: rank(frame, first, &next, &topo),
        chain,
        due,
        seq,
        lane: vec![LANES; count],
        ends: vec![0; count],
        marks: vec![0; count],
        place: vec![0; count],
        clock: lanes.ahead,
        moved: [0; LANES],
        placed: [2; LANES],
        drawn,
        spent: 0,
        queued,
        engine: None,
        load: [Load::Unknown; LANES],
        block: None,
    };
    let mut turns = Vec::with_capacity(total);
    let mut ready: Vec<u32> = topo.iter().copied().take_while(|&at| left[at as usize] == 0).collect();
    let mut held: Vec<bool> = (0..count).map(gone).collect();
    let mut passing: Vec<u32> = Vec::new();
    while turns.len() < total {
        ready.retain(|&at| {
            let unreal = matches!(frame.nodes[first + at as usize].what, What::Meet | What::Outside(..));
            if unreal {
                passing.push(at);
            }
            !unreal
        });
        let (at, lane) = if let Some(at) = passing.pop() {
            desk.pass_through(at);
            (at, LANES)
        } else if ready.is_empty() {
            let stuck = held.iter().position(|&held| !held).unwrap();
            tracing::error!(stuck, total, "the frame's passes wait for each other in a circle, which is cut");
            left[stuck] = 0;
            let node = &frame.nodes[first + stuck];
            if node.unreal() { (stuck as u32, LANES) } else { (stuck as u32, lanes.seat(node)) }
        } else {
            let (at, lane) = desk.choose(&ready);
            ready.retain(|&other| other != at);
            (at, lane)
        };
        if lane < LANES {
            desk.put(at, lane);
        }
        held[at as usize] = true;
        turns.push((at, lane));
        for &later in &next[at as usize] {
            let left = &mut left[later as usize];
            *left = left.saturating_sub(1);
            if *left == 0 && !held[later as usize] && !ready.contains(&later) {
                ready.push(later);
            }
        }
    }
    Order { first, turns }
}

#[derive(Clone, Copy)]
struct Need {
    at: usize,
    from: Units,
    to: Units,
    stale: Stale,
    wait: bool,
}

fn or(into: &mut [u64], from: &[u64]) {
    for (into, from) in into.iter_mut().zip(from) {
        *into |= from;
    }
}

fn has(bits: &[u64], at: usize) -> bool {
    bits[at / 64] >> (at % 64) & 1 != 0
}

fn put(bits: &mut [u64], at: usize) {
    bits[at / 64] |= 1 << (at % 64);
}

struct Writer<'a> {
    frame: &'a Frame,
    lanes: &'a Lanes,
    first: usize,
    old: usize,
    bits: Vec<u32>,
    words: usize,
    lane: Vec<usize>,
    pos: Vec<u32>,
    sheet: Vec<u32>,
    early: Vec<u64>,
    late: Vec<u64>,
    front: Vec<SmallVec<[Edge; 4]>>,
    later: Vec<Units>,
    queues: Vec<u32>,
    swept: Vec<Vec<u64>>,
    clean: Vec<Vec<u64>>,
    ran: Vec<Vec<(Units, Vec<u64>)>>,
    until: Vec<Vec<u64>>,
    opened: [Units; LANES],
    open: [Option<usize>; LANES],
    sheets: Vec<Sheet>,
    closed: Vec<usize>,
}

impl Writer<'_> {
    fn sealed(&self, at: usize) -> bool {
        !self.lanes.passes || matches!(self.frame.nodes[at].what, What::Whole(_) | What::Staged(_) | What::Signal(_) | What::Outside(..))
    }

    fn needs(&self, node: &Node) -> SmallVec<[Need; 16]> {
        let mut out = SmallVec::<[Need; 16]>::new();
        for edge in &node.before {
            let Some(at) = self.frame.index(edge.node).filter(|&at| !self.frame.ended(at)) else { continue };
            if !matches!(self.frame.nodes[at].what, What::Meet) {
                out.push(Need { at, from: edge.from, to: edge.to, stale: edge.stale, wait: edge.wait });
                continue;
            }
            let front = if at >= self.first { &self.front[at - self.first] } else { &self.frame.nodes[at].before };
            for held in front {
                if let Some(at) = self.frame.index(self.frame.real(held.node)).filter(|&at| !self.frame.ended(at)) {
                    out.push(Need { at, from: held.from, to: edge.to, stale: edge.stale, wait: edge.wait && held.wait });
                }
            }
        }
        out.sort_unstable_by_key(|need| (std::cmp::Reverse(self.pos[need.at]), std::cmp::Reverse(need.at)));
        out.dedup_by(|b, a| {
            let same = a.at == b.at;
            if same {
                (a.from, a.to, a.stale) = (a.from.with(b.from), a.to.with(b.to), a.stale.with(b.stale));
                a.wait |= b.wait;
            }
            same
        });
        for need in &mut out {
            let units = self.frame.nodes[need.at].units;
            let from = both(need.from, units);
            need.from = if from.is_empty() { units } else { from };
        }
        out
    }

    fn after(&self, at: usize, from: Units, into: &mut [u64]) {
        let whole = within(self.frame.nodes[at].units, before(from));
        let bit = self.bits[at] as usize;
        if whole {
            put(into, bit);
        }
        if at >= self.first {
            let known = if whole { &self.late } else { &self.early };
            or(into, &known[(bit - self.old) * self.words..][..self.words]);
        }
    }

    fn done(&self, done: &[u64], at: usize) -> bool {
        has(done, self.bits[at] as usize)
    }

    fn meet(&mut self, at: usize) {
        let needs = self.needs(&self.frame.nodes[at]);
        let mut done = vec![0u64; self.words];
        let mut front = SmallVec::<[Edge; 4]>::new();
        for need in needs {
            if self.done(&done, need.at) {
                continue;
            }
            self.after(need.at, need.from, &mut done);
            front.push(Edge {
                node: self.frame.base.wrapping_add(need.at as u32),
                from: need.from,
                to: need.to,
                stale: need.stale,
                wait: need.wait,
                bytes: 0,
            });
        }
        self.front[at - self.first] = front;
    }

    fn close(&mut self, sheet: usize) {
        let lane = self.sheets[sheet].lane;
        if self.open[lane] != Some(sheet) {
            return;
        }
        self.open[lane] = None;
        let mut bits = vec![0u64; self.words];
        for (_, ran) in &self.ran[lane] {
            or(&mut bits, ran);
        }
        self.until[sheet] = bits;
        self.closed.push(sheet);
    }

    fn sheet(&mut self, lane: usize, reasons: SmallVec<[Reason; 2]>) -> usize {
        if let Some(sheet) = self.open[lane] {
            if reasons.is_empty() {
                return sheet;
            }
            self.close(sheet);
        }
        self.sheets.push(Sheet { lane, reasons, ..Sheet::default() });
        self.until.push(Vec::new());
        self.open[lane] = Some(self.sheets.len() - 1);
        self.sheets.len() - 1
    }

    fn reason(&self, need: &Need, reasons: &mut SmallVec<[Reason; 2]>) {
        let node = &self.frame.nodes[need.at];
        let mut push = |reason: Reason| {
            let held = reasons.iter_mut().find(|held| match (**held, reason) {
                (Reason::Sheet(a), Reason::Sheet(b)) => self.sheets[a].lane == self.sheets[b].lane,
                (Reason::Lane(a, _), Reason::Lane(b, _)) => a == b,
                (Reason::Point(a, _), Reason::Point(b, _)) => a == b,
                _ => false,
            });
            match (held, reason) {
                (Some(Reason::Sheet(a)), Reason::Sheet(b)) => {
                    let place = |sheet: usize| self.closed.iter().position(|&closed| closed == sheet).unwrap_or(usize::MAX);
                    if place(b) > place(*a) {
                        *a = b;
                    }
                }
                (Some(Reason::Lane(_, a)), Reason::Lane(_, b)) | (Some(Reason::Point(_, a)), Reason::Point(_, b)) => *a = (*a).max(b),
                _ => reasons.push(reason),
            }
        };
        match (&node.what, node.sent) {
            (_, Some(sent)) => push(Reason::Lane(sent.lane, sent.value)),
            (What::Outside(points, _), None) => points.iter().for_each(|&(sem, value)| push(Reason::Point(sem, value))),
            _ if self.sheet[need.at] != NOWHERE => push(Reason::Sheet(self.sheet[need.at] as usize)),
            _ => {}
        }
    }

    fn lane_of(&self, at: usize) -> usize {
        match self.frame.nodes[at].sent {
            Some(sent) => sent.lane,
            None => self.lane[at],
        }
    }

    fn covers(&self, at: usize, to: Units, lane: usize) -> bool {
        self.frame.nodes[at].sent.is_none_or(|sent| within(to, sent.told) && sent.queues >> self.lanes.families[lane] & 1 != 0)
    }

    fn turn(&mut self, at: usize, lane: usize, copies: bool) {
        let frame = self.frame;
        let node = &frame.nodes[at];
        let words = self.words;
        let signal = matches!(node.what, What::Signal(_));
        let whole = self.sealed(at) && !signal && self.lanes.passes || matches!(node.what, What::Whole(_) | What::Staged(_));
        let mark = node.kind == Kind::Wall && !whole && !signal;
        let units = node.units;
        let mut done = vec![0u64; words];
        if let Some(least) = each(units).next() {
            done.copy_from_slice(&self.swept[lane * UNITS + least]);
            for unit in each(units) {
                for (done, swept) in done.iter_mut().zip(&self.swept[lane * UNITS + unit]) {
                    *done &= swept;
                }
            }
        }
        let mut partly = done.clone();
        let mut picked = SmallVec::<[Need; 8]>::new();
        let mut guard: Option<(Units, Units, Stale)> = None;
        let mut reasons = SmallVec::<[Reason; 2]>::new();
        let mut unseen = (Units::NONE, Stale::NONE);
        let mut near = 0;
        for need in self.needs(node) {
            let own = self.lane_of(need.at) == lane && !matches!(frame.nodes[need.at].what, What::Outside(..) if frame.nodes[need.at].sent.is_none());
            if own && (!need.wait || signal || mark && need.stale == Stale::NONE) {
                continue;
            }
            if self.done(&done, need.at) {
                let left = (0..KINDS).filter(|kind| need.stale.0 >> kind & 1 != 0 && !self.done(&self.clean[lane * KINDS + kind], need.at));
                let left = left.fold(Stale::NONE, |all, kind| all.with(Stale(1 << kind)));
                if left != Stale::NONE {
                    unseen = (unseen.0.with(need.to), unseen.1.with(left));
                }
                continue;
            }
            let passed = frame.nodes[need.at].kind == Kind::Wall;
            let fit = !whole && !signal && !passed && !self.sealed(need.at) && self.covers(need.at, need.to, lane);
            if own && !fit {
                let (from, to, stale) = guard.unwrap_or((Units::NONE, Units::NONE, Stale::NONE));
                let until = if passed { Units::ALL } else { need.from };
                guard = Some((from.with(until), to.with(need.to), stale.with(need.stale)));
                self.after(need.at, until, &mut done);
                continue;
            }
            if !fit {
                if self.sheet[need.at] != NOWHERE {
                    self.close(self.sheet[need.at] as usize);
                }
                self.reason(&need, &mut reasons);
                self.after(need.at, Units::ALL, &mut done);
                unseen = (unseen.0.with(need.to), unseen.1.with(need.stale));
                continue;
            }
            near += usize::from(own);
            picked.push(need);
            if own && within(need.from.with(need.to), RASTER) {
                continue;
            }
            let full = within(units, after(need.to));
            self.after(need.at, need.from, if full { &mut done } else { &mut partly });
        }
        if picked.len() > MOST_WAITS && near != 0 {
            let lanes: SmallVec<[usize; 16]> = picked.iter().map(|need| self.lane_of(need.at)).collect();
            let mut lanes = lanes.into_iter();
            picked.retain(|need| {
                if lanes.next() != Some(lane) {
                    return true;
                }
                let (from, to, stale) = guard.unwrap_or((Units::NONE, Units::NONE, Stale::NONE));
                guard = Some((from.with(need.from), to.with(need.to), stale.with(need.stale)));
                false
            });
        }
        let fresh = Units(units.0 & !self.opened[lane].0);
        if !fresh.is_empty() && !signal {
            if self.opened[lane].is_empty() && self.lanes.guard[lane] {
                guard = Some((Units::ALL, Units::ALL, EVERY));
            }
            self.opened[lane] = self.opened[lane].with(units);
            unseen = (unseen.0.with(fresh), EVERY);
        }
        if (whole || !self.lanes.passes) && !signal && guard.is_none() && unseen.1 != Stale::NONE {
            guard = Some((Units::NONE, unseen.0, unseen.1));
        }
        for reason in &reasons {
            let mut bits = vec![0u64; words];
            match *reason {
                Reason::Sheet(sheet) => or(&mut bits, &self.until[sheet]),
                Reason::Lane(from, value) => {
                    for (at, _) in frame.nodes.iter().take(self.first).enumerate().filter(|(_, node)| node.sent.is_some_and(|sent| sent.lane == from && sent.value <= value)) {
                        if self.bits[at] != NOWHERE {
                            put(&mut bits, self.bits[at] as usize);
                        }
                    }
                }
                Reason::Point(..) => {}
            }
            or(&mut done, &bits);
            for unit in 0..UNITS {
                or(&mut self.swept[lane * UNITS + unit], &bits);
            }
        }
        if let Some((from, to, stale)) = &mut guard {
            (*to, *stale) = (Units::ALL, stale.with(unseen.1));
            unseen = (Units::NONE, Stale::NONE);
            let all = before(*from);
            let mut bits = vec![0u64; words];
            for (_, ran) in self.ran[lane].iter().filter(|(units, _)| within(*units, all)) {
                or(&mut bits, ran);
            }
            or(&mut bits, &done);
            for unit in each(after(*to)) {
                or(&mut self.swept[lane * UNITS + unit], &bits);
            }
            for kind in (0..KINDS).filter(|kind| stale.0 >> kind & 1 != 0) {
                or(&mut self.clean[lane * KINDS + kind], &bits);
            }
            or(&mut done, &bits);
        }
        if let What::Signal(index) = node.what {
            let own = self.open[lane].filter(|&sheet| !self.sheets[sheet].copies || self.sheets[sheet].turns.is_empty());
            if own.is_none() && let Some(sheet) = self.open[lane] {
                self.close(sheet);
            }
            let alone = !reasons.is_empty();
            let sheet = self.sheet(lane, reasons);
            let turns = self.sheets[sheet].turns.len();
            let node = frame.base.wrapping_add(at as u32);
            self.sheets[sheet].signals.push(Told { after: turns, index, node });
            self.sheet[at] = sheet as u32;
            if alone {
                self.close(sheet);
            }
            self.known(at, lane, &done, &partly);
            return;
        }
        let bit = 1 << self.lanes.families[lane];
        let mut waits = SmallVec::<[VkPassWaitPENGVIN; 4]>::new();
        let mut chained = false;
        let mut crosses = false;
        let mut stale = Stale::NONE;
        for need in &picked {
            if self.sheet[need.at] != NOWHERE && self.lane[need.at] != lane {
                self.close(self.sheet[need.at] as usize);
            }
            chained |= node.kind == Kind::Compute && frame.nodes[need.at].kind == Kind::Compute && self.lane_of(need.at) == lane;
            crosses |= self.lane_of(need.at) != lane;
            self.later[need.at] = self.later[need.at].with(need.to);
            self.queues[need.at] |= bit;
            stale = stale.with(need.stale);
            waits.push(VkPassWaitPENGVIN {
                pass: frame.base.wrapping_add(need.at as u32),
                from: need.from,
                to: need.to,
                stale: need.stale,
            });
        }
        if unseen.1 != Stale::NONE {
            stale = stale.with(unseen.1);
            match waits.iter_mut().find(|wait| within(unseen.0, after(wait.to))) {
                Some(wait) => wait.stale = wait.stale.with(unseen.1),
                None if self.lanes.passes && !whole => waits.push(VkPassWaitPENGVIN { pass: 0, from: Units::NONE, to: unseen.0, stale: unseen.1 }),
                None => {}
            }
        }
        if !chained {
            for kind in (0..KINDS).filter(|kind| stale.0 >> kind & 1 != 0) {
                or(&mut self.clean[lane * KINDS + kind], &done);
            }
        }
        let sheet = self.sheet(lane, reasons);
        self.sheet[at] = sheet as u32;
        self.known(at, lane, &done, &partly);
        let held = &mut self.sheets[sheet];
        let show = mark && node.made.meets(Units::HOST);
        held.turns.push(Turn { node: frame.base.wrapping_add(at as u32), guard, show, crosses, waits, later: Units::NONE, queues: 0 });
        held.ns += node.ns;
        held.copies |= copies;
        if held.ns >= LONGEST {
            self.close(sheet);
        }
    }

    fn known(&mut self, at: usize, lane: usize, done: &[u64], partly: &[u64]) {
        let own = (self.bits[at] as usize - self.old) * self.words;
        self.early[own..][..self.words].copy_from_slice(done);
        let late = &mut self.late[own..][..self.words];
        late.copy_from_slice(done);
        or(late, partly);
        let units = self.frame.nodes[at].units;
        let mut bits = late.to_vec();
        put(&mut bits, self.bits[at] as usize);
        self.tally(lane, units, &bits);
        self.lane[at] = lane;
    }

    fn tally(&mut self, lane: usize, units: Units, bits: &[u64]) {
        match self.ran[lane].iter_mut().find(|(held, _)| *held == units) {
            Some((_, ran)) => or(ran, bits),
            None => self.ran[lane].push((units, bits.to_vec())),
        }
    }
}

fn numbered(frame: &Frame, first: usize) -> (Vec<u32>, usize, usize) {
    let mut bits = vec![NOWHERE; frame.nodes.len()];
    let mut old = 0;
    let mut note = |id: u32| {
        if let Some(at) = frame.index(id).filter(|&at| at < first && bits[at] == NOWHERE) {
            bits[at] = old;
            old += 1;
        }
    };
    for edge in frame.nodes.range(first..).flat_map(|node| &node.before) {
        let id = frame.real(edge.node);
        match frame.index(id) {
            Some(at) if at < first && frame.nodes[at].unreal() => {
                frame.nodes[at].before.iter().for_each(|held| note(frame.real(held.node)));
            }
            _ => note(id),
        }
    }
    let mut real = 0;
    for at in first..bits.len() {
        if !frame.nodes[at].unreal() {
            bits[at] = old + real;
            real += 1;
        }
    }
    (bits, old as usize, real as usize)
}

pub(super) fn plan(frame: &mut Frame, card: &Plan, lanes: &Lanes, copied: impl Fn(usize) -> bool) -> Vec<Sheet> {
    let Order { first, turns } = arrange(frame, card, lanes);
    let nodes = frame.nodes.len();
    let count = nodes - first;
    let (bits, old, real) = numbered(frame, first);
    let words = (old + real).div_ceil(64).max(1);
    let copies: Vec<bool> = (first..nodes)
        .map(|at| frame.list_of(&frame.nodes[at]).is_some_and(|list| copied(list as usize)))
        .collect();
    let mut writer = Writer {
        frame,
        lanes,
        first,
        old,
        bits,
        words,
        lane: vec![LANES; nodes],
        pos: vec![0; nodes],
        sheet: vec![NOWHERE; nodes],
        early: vec![0; real * words],
        late: vec![0; real * words],
        front: vec![SmallVec::new(); count],
        later: vec![Units::NONE; nodes],
        queues: vec![0; nodes],
        swept: vec![vec![0; words]; LANES * UNITS],
        clean: vec![vec![0; words]; LANES * KINDS],
        ran: vec![Vec::new(); LANES],
        until: Vec::new(),
        opened: [Units::NONE; LANES],
        open: [None; LANES],
        sheets: Vec::new(),
        closed: Vec::new(),
    };
    for at in 0..first {
        let node = &writer.frame.nodes[at];
        if let Some(sent) = node.sent.filter(|_| !writer.frame.ended(at) && writer.bits[at] != NOWHERE) {
            let mut bits = vec![0u64; words];
            put(&mut bits, writer.bits[at] as usize);
            writer.tally(sent.lane, node.units, &bits);
        }
    }
    for (turn, &(at, lane)) in turns.iter().enumerate() {
        let node = first + at as usize;
        writer.pos[node] = turn as u32 + 1;
        match writer.frame.nodes[node].what {
            What::Meet => writer.meet(node),
            What::Outside(..) => {}
            _ => writer.turn(node, lane, copies[at as usize]),
        }
    }
    for lane in 0..LANES {
        if let Some(sheet) = writer.open[lane] {
            writer.close(sheet);
        }
    }
    let Writer { mut sheets, closed, mut later, mut queues, front, .. } = writer;
    for (at, front) in front.into_iter().enumerate() {
        if matches!(frame.nodes[first + at].what, What::Meet) {
            frame.settle(first + at, front);
        }
    }
    if lanes.passes {
        let families = 1 << lanes.families[GRAPHICS] | lanes.beside.map_or(0, |lane| 1 << lanes.families[lane]);
        for (at, open) in frame.open().into_iter().enumerate().skip(first) {
            if open {
                (later[at], queues[at]) = (Units::ALL, queues[at] | families);
            }
        }
    }
    for turn in sheets.iter_mut().flat_map(|sheet| &mut sheet.turns) {
        let at = turn.node.wrapping_sub(frame.base) as usize;
        if !matches!(frame.nodes[at].what, What::Whole(_) | What::Staged(_)) {
            (turn.later, turn.queues) = (later[at], queues[at]);
        }
    }
    let mut place = vec![0; sheets.len()];
    for (at, &sheet) in closed.iter().enumerate() {
        place[sheet] = at;
    }
    let mut sheets: Vec<Option<Sheet>> = sheets.into_iter().map(Some).collect();
    closed
        .into_iter()
        .filter_map(|sheet| sheets[sheet].take())
        .map(|mut sheet| {
            for reason in &mut sheet.reasons {
                if let Reason::Sheet(other) = reason {
                    *other = place[*other];
                }
            }
            sheet
        })
        .collect()
}
