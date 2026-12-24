use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap, HashMap, VecDeque};
use std::hash::BuildHasherDefault;
use std::sync::{Arc, Mutex};

use smallvec::{SmallVec, smallvec};

use super::super::fence::FenceRef;
use super::super::list::a8_copy;
use super::super::sends::{self, Note};
use super::super::sync::{LANES, Points};
use super::super::slot_map::FastHasher;
use super::super::{bound, crumbs};
use super::areas::{Anywhere, Area, Areas, CROWDED, Late, Log, Made, Of, View};
use super::clock::{self, Keys};
use super::closure::Closure;
use super::cost::{Cost, Costs, Guess, Load};
use super::memory::{STRUCTURES, Told, Use};
use super::pass::{Ask, EVERYTHING, Kind, Pass, Place, SHADING, Step};
use super::{fuse, hits, order};
use crate::um::{self, Backing};
use crate::vk::ffi::pass::{Stale, Units};
use crate::vk::ffi::{VkCommandBuffer, VkSemaphore};

pub(in crate::d3d12x) type Steps = Arc<Recorded>;

#[derive(Default)]
pub(in crate::d3d12x) struct Recorded {
    steps: Vec<Step>,
    acts: Vec<Act>,
    asks: Vec<Asked>,
    named: Vec<Named>,
    ranges: Vec<(u64, u64)>,
    wrote: Vec<u32>,
    slots: Vec<(u64, u32, u32)>,
    words: Vec<(u64, u32)>,
    by: Vec<(u32, u32)>,
}

enum Act {
    Asks(std::ops::Range<usize>),
    Run(Run),
}

struct Asked {
    ask: Ask,
    range: u32,
    again: bool,
}

struct Run {
    steps: std::ops::Range<usize>,
    named: std::ops::Range<usize>,
    kind: Kind,
    guess: Guess,
    units: Units,
    made: Units,
    unknown: Units,
    reads: Units,
    constants: Units,
    bytes: u64,
    program: Option<u64>,
    place: Place,
    mark: Option<u64>,
}

#[derive(Clone, Copy)]
struct Named {
    range: u32,
    units: Units,
    write: bool,
    whole: bool,
}

impl std::ops::Deref for Recorded {
    type Target = [Step];

    fn deref(&self) -> &[Step] {
        &self.steps
    }
}

#[derive(Default)]
struct Ranges {
    known: Names,
    told: Vec<[(usize, Units); 2]>,
}

impl Ranges {
    fn name(&mut self, ranges: &mut Vec<(u64, u64)>, range: (u64, u64)) -> u32 {
        *self.known.entry(range).or_insert_with(|| {
            ranges.push(range);
            self.told.push([(0, Units::NONE); 2]);
            ranges.len() as u32 - 1
        })
    }
}

impl From<Vec<Step>> for Recorded {
    fn from(steps: Vec<Step>) -> Self {
        let card = super::card();
        let guess = |pass: &Pass| card.map_or(Guess::NONE, |card| Guess::of(card, pass));
        let mut out = Self::default();
        let mut ranges = Ranges::default();
        let mut next = 0;
        while let Some(step) = steps.get(next) {
            let first = next;
            next += 1;
            let pass = match step {
                Step::Barrier(asks) => {
                    let from = out.asks.len();
                    for (at, ask) in asks.iter().enumerate() {
                        let same = |held: &Ask| (held.from, held.to, held.stale) == (ask.from, ask.to, ask.stale);
                        let range = named_by(ask).map_or(NONE, |range| ranges.name(&mut out.ranges, range));
                        out.asks.push(Asked { ask: *ask, range, again: asks[..at].iter().rev().take(8).any(same) });
                    }
                    out.acts.push(Act::Asks(from..out.asks.len()));
                    continue;
                }
                Step::Pass(pass) => pass,
            };
            let mut all = guess(pass);
            let mut ns = clock::paced(all.ns);
            let mut program = pass.program;
            if light(pass, ns) {
                while let Some(Step::Pass(other)) = steps.get(next).filter(|_| next - first < MOST_TOGETHER) {
                    let more = guess(other);
                    let took = clock::paced(more.ns);
                    if other.kind != pass.kind || !light(other, took) || ns + took > TOGETHER {
                        break;
                    }
                    ns += took;
                    all = all.with(more);
                    program = program.filter(|_| other.program == program);
                    next += 1;
                }
            }
            let run = out.run(&steps, first..next, &mut ranges);
            out.acts.push(Act::Run(Run { guess: all, program, ..run }));
        }
        out.steps = steps;
        out
    }
}

impl Recorded {
    pub(in crate::d3d12x) fn follows(mut self, told: Told) -> Self {
        let mut at = HashMap::new();
        for (step, held) in self.steps.iter().enumerate() {
            if let Step::Pass(pass) = held
                && pass.uses.ticket != 0
            {
                at.insert(pass.uses.ticket, step as u32);
            }
        }
        self.by = told.by.iter().filter_map(|(word, ticket)| Some((*word, *at.get(ticket)?))).collect();
        self.words = told.words;
        self
    }

    fn run(&mut self, steps: &[Step], held: std::ops::Range<usize>, ranges: &mut Ranges) -> Run {
        let from = self.named.len();
        let mut run = Run {
            steps: held.clone(),
            named: from..from,
            kind: Kind::Wall,
            guess: Guess::NONE,
            units: Units::NONE,
            made: Units::NONE,
            unknown: Units::NONE,
            reads: Units::NONE,
            constants: Units::NONE,
            bytes: 0,
            program: None,
            place: Place::default(),
            mark: None,
        };
        for at in held.clone() {
            let Step::Pass(pass) = &steps[at] else { continue };
            if at == held.start {
                (run.kind, run.place) = (pass.kind, pass.place);
            }
            let uses = &pass.uses;
            run.units = run.units.with(pass.units);
            run.unknown = run.unknown.with(uses.unnamed_writes);
            run.reads = run.reads.with(uses.unnamed_reads);
            run.constants = run.constants.with(uses.unnamed_constants);
            self.slots.extend(uses.slots.iter().enumerate().map(|(slot, held)| (held.at, at as u32, slot as u32)));
            for span in &uses.spans {
                let range = ranges.name(&mut self.ranges, (span.start, span.end));
                let told = &mut ranges.told[range as usize];
                if span.write && told[1].0 == 0 {
                    self.wrote.push(range);
                }
                let told = &mut told[usize::from(span.write)];
                let own = held.start + 1;
                if told.0 == own && within(span.units, told.1) {
                    continue;
                }
                *told = (own, if told.0 == own { told.1.with(span.units) } else { span.units });
                run.units = run.units.with(span.units);
                run.bytes = run.bytes.saturating_add(span.end - span.start);
                if span.write {
                    run.made = run.made.with(span.units);
                    if run.kind == Kind::Wall && run.mark.is_none() && span.end - span.start <= 8 {
                        run.mark = Some(span.start);
                    }
                }
                self.named.push(Named { range, units: span.units, write: span.write, whole: span.whole });
            }
        }
        run.named.end = self.named.len();
        run
    }
}

pub(super) const QUEUES: usize = 12;
const UNITS: usize = 9;
const KINDS: usize = 5;
const SHADERS: [Units; 3] = [Units::GEOMETRY, Units::PIXEL, Units::COMPUTE];
const READS: usize = 0;
const CONSTANTS: usize = 1;
const OUTSIDE: u8 = u8::MAX;
const RASTER: Units = Units(Units::DEPTH.0 | Units::COLOR.0);
const PARTS: usize = 1 << 16;
const ROWS: usize = 32;
const WINDOW: usize = 1024;
const NEARBY: u64 = 64;
const NONE: u32 = u32::MAX;
const MOST_TOGETHER: usize = 48;
const TOGETHER: u64 = 150_000;
const LIGHT: u64 = 20_000;
const MOST_KIN: usize = 4;
const LEAST_KIN: u64 = 64 << 10;
pub(super) const EVERY: Stale = Stale(0x1f);
const SEEN: Stale = Stale(Stale::TEXTURE.0 | Stale::DATA.0);

pub(super) type Space = Option<Backing>;
type Reach = [[u64; UNITS]; QUEUES];

pub(super) fn each(units: Units) -> impl Iterator<Item = usize> {
    let mut left = units.0;
    std::iter::from_fn(move || {
        if left == 0 {
            return None;
        }
        let at = left.trailing_zeros() as usize;
        left &= left - 1;
        Some(at)
    })
}

pub(super) const fn both(a: Units, b: Units) -> Units {
    Units(a.0 & b.0)
}

pub(super) const fn within(part: Units, whole: Units) -> bool {
    part.0 & !whole.0 == 0
}

pub(super) const fn before(units: Units) -> Units {
    let drawn = units.0 & Units::DRAWS.0;
    let mut all = units.0;
    if drawn != 0 {
        all |= (2 << drawn.ilog2()) - 1;
    }
    if units.0 & Units::COMPUTE.0 != 0 {
        all |= Units::FRONT.0;
    }
    Units(all)
}

pub(super) const fn after(units: Units) -> Units {
    let drawn = units.0 & Units::DRAWS.0;
    let mut all = units.0;
    if drawn != 0 {
        all |= Units::DRAWS.0 & !((1 << drawn.trailing_zeros()) - 1);
    }
    if units.0 & Units::FRONT.0 != 0 {
        all |= Units::COMPUTE.0;
    }
    Units(all)
}

fn shading(units: Units) -> impl Iterator<Item = (usize, Units)> {
    let other = Units::GEOMETRY.0 | Units::PIXEL.0 | Units::COMPUTE.0;
    let loose = units.0 & !other != 0;
    SHADERS.into_iter().enumerate().filter(move |(_, unit)| loose || units.meets(*unit)).map(move |(slot, unit)| {
        (slot, if units.meets(unit) { unit } else { units })
    })
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Edge {
    pub node: u32,
    pub from: Units,
    pub to: Units,
    pub stale: Stale,
    pub wait: bool,
    pub bytes: u64,
}

pub(super) enum What {
    Pass { list: u32, step: u32 },
    Batch(u32),
    Joined(u32),
    Whole(u32),
    Staged(Arc<a8_copy::Copy>),
    Signal(u32),
    Outside(SmallVec<[(VkSemaphore, u64); 2]>, Option<FenceRef>),
    Meet,
    Merged(u32),
    Sent,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Sent {
    pub lane: usize,
    pub value: u64,
    pub told: Units,
    pub queues: u32,
}

pub(super) struct Node {
    pub what: What,
    pub queue: u8,
    pub home: u8,
    pub free: bool,
    pub kind: Kind,
    pub units: Units,
    pub made: Units,
    pub before: SmallVec<[Edge; 4]>,
    pub kin: SmallVec<[(u32, u64); 4]>,
    pub ns: u64,
    pub guess: u64,
    pub keys: Keys,
    pub load: Load,
    pub bytes: u64,
    pub sent: Option<Sent>,
    pub turn: u32,
    pub program: Option<u64>,
    pub place: Place,
    at: u64,
    fleeting: bool,
    rough: bool,
}

impl Node {
    fn new(what: What, queue: usize, at: u64) -> Self {
        Self {
            what,
            queue: queue as u8,
            home: 0,
            free: false,
            kind: Kind::Wall,
            units: Units::ALL,
            made: Units::ALL,
            before: SmallVec::new(),
            kin: SmallVec::new(),
            ns: 0,
            guess: 0,
            keys: [0; 2],
            load: Load::Unknown,
            bytes: 0,
            sent: None,
            turn: u32::MAX,
            program: None,
            place: Place::default(),
            at,
            fleeting: false,
            rough: true,
        }
    }

    pub(super) fn unreal(&self) -> bool {
        matches!(self.what, What::Meet | What::Merged(_))
    }
}

struct Fact {
    at: u64,
    tied: (u32, Units, Units, Stale),
    current: u32,
    units: Units,
    made: Units,
    queue: u8,
    over: bool,
    seen: bool,
    merged: bool,
    outside: bool,
}

impl Fact {
    fn of(node: &Node) -> Self {
        Self {
            at: node.at,
            tied: (0, Units::NONE, Units::NONE, Stale::NONE),
            current: 0,
            units: node.units,
            made: node.made,
            queue: node.queue,
            over: false,
            seen: false,
            merged: false,
            outside: matches!(node.what, What::Outside(..)),
        }
    }
}

pub(super) struct List {
    pub cmd: VkCommandBuffer,
    pub op: u32,
    steps: Steps,
}

enum Member {
    Step(u32),
    Joined(u32),
}

struct Batch {
    list: u32,
    rough: bool,
    parts: Vec<Member>,
}

struct Dense {
    words: usize,
    sets: Vec<u64>,
    chosen: Vec<u32>,
    near: Vec<SmallVec<[u32; 6]>>,
}

pub(in crate::d3d12x) enum Event {
    List { key: usize, lane: usize, op: u32, cmd: VkCommandBuffer, steps: Option<Steps>, strict: bool },
    Staged { key: usize, lane: usize, copy: Arc<a8_copy::Copy> },
    Signal { key: usize, lane: usize, sem: VkSemaphore, value: u64 },
    Fence { key: usize, lane: usize, fence: FenceRef, sem: VkSemaphore, value: u64 },
    Memory { key: usize, lane: usize, at: u64, points: SmallVec<[(VkSemaphore, u64); 2]>, within: bool },
}

#[derive(Clone, Copy)]
pub(super) struct Access {
    pub node: u32,
    pub units: Units,
    pub queue: u8,
    pub seen: bool,
    pub at: u64,
}

#[derive(Clone, Default)]
struct Piece {
    space: Space,
    start: u64,
    end: u64,
    made: bool,
    writes: SmallVec<[Access; 2]>,
    reads: Vec<Access>,
}

impl Piece {
    fn is(&self, part: &Part) -> bool {
        self.start == part.start && self.end == part.end && self.space == part.space
    }
}

#[derive(Clone, Copy)]
struct Part {
    space: Space,
    start: u64,
    end: u64,
    piece: u32,
    young: Option<bool>,
}

impl Part {
    fn new((space, start, end): (Space, u64, u64)) -> Self {
        Self { space, start, end, piece: NONE, young: None }
    }
}

struct Range {
    first: u32,
    end: u32,
    quiet: u32,
    lost: bool,
}

type Names = HashMap<(u64, u64), u32, BuildHasherDefault<FastHasher<16>>>;

#[derive(Default)]
struct Pool {
    join: Option<u32>,
    fresh: Vec<u32>,
}

impl Pool {
    fn of(node: u32) -> Self {
        Self { join: Some(node), fresh: Vec::new() }
    }

    fn push(&mut self, node: u32) {
        if self.join != Some(node) && !self.fresh.iter().rev().take(4).any(|&held| held == node) {
            self.fresh.push(node);
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mark {
    Nothing,
    Read,
    Shown,
}

struct Snapshot {
    node: u32,
    reach: Box<Reach>,
    writers: Option<u32>,
    readers: Option<u32>,
    walls: SmallVec<[(u8, u32); 4]>,
}

struct Queue {
    key: usize,
    home: usize,
    closed: bool,
    at: u64,
    turns: u64,
    reach: Box<[Reach; UNITS]>,
    stale: Box<[[[u64; QUEUES]; KINDS]; UNITS]>,
    all: Pool,
    writers: Pool,
    released: [[Pool; 2]; 3],
    loose: [[Vec<u32>; 2]; 3],
    readers: [Pool; 3],
    fenced: Pool,
    told: Pool,
    walls: SmallVec<[(u8, u32); 4]>,
}

impl Queue {
    fn new(key: usize, home: usize) -> Self {
        Self {
            key,
            home,
            closed: false,
            at: 1,
            turns: 1,
            reach: Box::new([[[0; UNITS]; QUEUES]; UNITS]),
            stale: Box::new([[[0; QUEUES]; KINDS]; UNITS]),
            all: Pool::default(),
            writers: Pool::default(),
            released: Default::default(),
            loose: Default::default(),
            readers: Default::default(),
            fenced: Pool::default(),
            told: Pool::default(),
            walls: SmallVec::new(),
        }
    }

    fn walled(&mut self, from: u8, node: u32) {
        match self.walls.iter_mut().find(|(held, _)| from != OUTSIDE && *held == from) {
            Some((_, held)) => *held = node,
            None => self.walls.push((from, node)),
        }
    }

    fn refresh(&mut self, own: usize, known: usize, unit: usize, kinds: impl Iterator<Item = usize>, at: u64) {
        let reach = &self.reach[unit];
        for kind in kinds {
            for (source, (held, reach)) in self.stale[unit][kind].iter_mut().zip(reach).take(known).enumerate() {
                let now = if source == own { at } else { reach.iter().copied().max().unwrap_or(0) };
                *held = (*held).max(now);
            }
        }
    }
}

fn light(pass: &Pass, ns: u64) -> bool {
    let traces = |span: &Use| !span.write && (span.start, span.end) == STRUCTURES;
    matches!(pass.kind, Kind::Compute | Kind::Draws | Kind::Copy | Kind::Clear) && ns <= LIGHT && !fuse::chosen(&pass.body) && !pass.uses.spans.iter().any(traces)
}

fn late(program: Option<u64>) {
    const TOLD: usize = 16;
    static SEEN: Mutex<Vec<u64>> = Mutex::new(Vec::new());
    let Some(program) = program else { return };
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    if seen.len() < TOLD && !seen.contains(&program) {
        seen.push(program);
        tracing::info!(program = format_args!("{program:08x}"), "the title set a constant after the call that reads it: what the call touches follows the title's barriers");
    }
}

fn named_by(ask: &Ask) -> Option<(u64, u64)> {
    ask.memory.filter(|&(start, end)| start < end && (start, end) != EVERYTHING)
}

fn spread(parts: &mut &[(usize, Backing, u64, u64)], range: usize, (start, end): (u64, u64), out: &mut Vec<Part>) {
    let mut pooled = 0;
    while let Some((&(_, backing, offset, bytes), rest)) = parts.split_first().filter(|(part, _)| part.0 == range) {
        if matches!(backing, Backing::Pool(_) | Backing::Place) {
            pooled += bytes;
        }
        out.push(Part::new((Some(backing), offset, offset.saturating_add(bytes))));
        *parts = rest;
    }
    if pooled < end - start {
        out.push(Part::new((None, start, end)));
    }
}

fn furthest(into: &mut [[u64; UNITS]], from: &[[u64; UNITS]]) {
    for (into, from) in into.iter_mut().flatten().zip(from.iter().flatten()) {
        *into = (*into).max(*from);
    }
}

#[derive(Clone, Copy)]
struct Reaching {
    id: u32,
    queue: usize,
    units: Units,
    write: bool,
    whole: bool,
}

#[derive(Clone, Copy, Default)]
struct Aim {
    id: u32,
    units: Units,
    until: [u64; QUEUES],
    read: bool,
}

#[derive(Default)]
struct Extra {
    spans: SmallVec<[Use; 2]>,
    ranges: SmallVec<[u32; 2]>,
    reads: Units,
    writes: Units,
    constants: Units,
}

#[derive(Default)]
pub(super) struct Frame {
    pub(super) base: u32,
    pub(super) first: u32,
    pub(super) nodes: VecDeque<Node>,
    facts: VecDeque<Fact>,
    pub(super) lists: Vec<List>,
    pub(super) joined: Vec<Pass>,
    batches: Vec<Batch>,
    pub(super) signals: Vec<(VkSemaphore, u64)>,
    queues: Vec<Queue>,
    memory: BTreeMap<(Space, u64), u32>,
    pieces: Vec<Piece>,
    free: Vec<u32>,
    areas: Areas,
    everywhere: Anywhere,
    made: Made,
    closure: Closure,
    aim: Aim,
    tidy: usize,
    fences: VecDeque<(VkSemaphore, u64, Arc<Snapshot>)>,
    marks: HashMap<u64, Arc<Snapshot>>,
    extra: HashMap<(u32, u32), Extra>,
    ranges: Vec<(u64, u64)>,
    named: Names,
    names: Vec<u32>,
    heads: Vec<usize>,
    known: Vec<Range>,
    laid: Vec<Part>,
    parts: Vec<(usize, Backing, u64, u64)>,
    lost: Vec<usize>,
    strays: bool,
    blind: bool,
    titles: um::Names,
}

impl Frame {
    pub(super) fn index(&self, id: u32) -> Option<usize> {
        let at = id.wrapping_sub(self.base) as usize;
        (at < self.nodes.len()).then_some(at)
    }

    pub(super) fn node(&self, id: u32) -> Option<&Node> {
        self.nodes.get(id.wrapping_sub(self.base) as usize)
    }

    fn node_mut(&mut self, id: u32) -> Option<&mut Node> {
        self.nodes.get_mut(id.wrapping_sub(self.base) as usize)
    }

    fn fact(&self, id: u32) -> Option<&Fact> {
        self.facts.get(id.wrapping_sub(self.base) as usize)
    }

    fn fact_mut(&mut self, id: u32) -> Option<&mut Fact> {
        self.facts.get_mut(id.wrapping_sub(self.base) as usize)
    }

    pub(super) fn ended(&self, at: usize) -> bool {
        self.facts[at].over
    }

    pub(super) fn live(&self, id: u32) -> bool {
        self.fact(id).is_some_and(|fact| !fact.over)
    }

    pub(super) fn real(&self, mut id: u32) -> u32 {
        while self.fact(id).is_some_and(|fact| fact.merged)
            && let Some(Node { what: What::Merged(to), .. }) = self.node(id)
        {
            id = *to;
        }
        id
    }

    fn step(&self, list: u32, step: u32) -> Option<&Pass> {
        match self.lists[list as usize].steps.get(step as usize) {
            Some(Step::Pass(pass)) => Some(pass),
            _ => None,
        }
    }

    pub(super) fn pass(&self, node: &Node) -> Option<&Pass> {
        match node.what {
            What::Pass { list, step } => self.step(list, step),
            What::Joined(at) => self.joined.get(at as usize),
            _ => None,
        }
    }

    pub(super) fn passes(&self, node: &Node) -> impl Iterator<Item = &Pass> {
        let batch = match node.what {
            What::Batch(at) => self.batches.get(at as usize),
            _ => None,
        };
        let held = batch.into_iter().flat_map(|batch| {
            batch.parts.iter().filter_map(|part| match *part {
                Member::Step(step) => self.step(batch.list, step),
                Member::Joined(at) => self.joined.get(at as usize),
            })
        });
        self.pass(node).into_iter().chain(held)
    }

    pub(super) fn count(&self, node: &Node) -> usize {
        match node.what {
            What::Batch(at) => self.batches[at as usize].parts.len(),
            _ => 1,
        }
    }

    pub(super) fn list_of(&self, node: &Node) -> Option<u32> {
        match node.what {
            What::Pass { list, .. } | What::Whole(list) => Some(list),
            What::Batch(at) => Some(self.batches[at as usize].list),
            _ => None,
        }
    }

    fn push(&mut self, mut node: Node) -> u32 {
        loop {
            let id = self.base.wrapping_add(self.nodes.len() as u32);
            if id != 0 {
                node.turn = node.turn.min(id.wrapping_sub(self.first));
                self.facts.push_back(Fact::of(&node));
                self.nodes.push_back(node);
                self.closure.open(id);
                return id;
            }
            let blank = Node::new(What::Meet, 0, 0);
            self.facts.push_back(Fact::of(&blank));
            self.nodes.push_back(blank);
            self.closure.open(id);
        }
    }

    pub(super) fn begin(&mut self, done: &Points, passed: &dyn Fn(VkSemaphore, u64) -> bool) {
        if self.base == 0 && self.nodes.is_empty() {
            self.base = 1;
        }
        for at in 0..self.nodes.len() {
            if self.facts[at].over {
                continue;
            }
            let node = &self.nodes[at];
            let over = match (&node.what, node.sent) {
                (_, Some(sent)) => done[sent.lane] >= sent.value,
                (What::Outside(points, _), _) => points.iter().all(|&(sem, value)| passed(sem, value)),
                (What::Merged(to), _) => !self.live(*to),
                (What::Meet, _) => node.before.iter().all(|edge| !self.live(self.real(edge.node))),
                _ => true,
            };
            self.facts[at].over = over;
        }
        while self.facts.front().is_some_and(|fact| fact.over) {
            self.facts.pop_front();
            self.nodes.pop_front();
            self.base = self.base.wrapping_add(1);
        }
        self.first = self.base.wrapping_add(self.nodes.len() as u32);
        let (mut fences, mut marks) = (std::mem::take(&mut self.fences), std::mem::take(&mut self.marks));
        fences.retain(|(_, _, told)| self.live(told.node));
        marks.retain(|_, told| self.live(told.node));
        (self.fences, self.marks) = (fences, marks);
        let mut queues = std::mem::take(&mut self.queues);
        for held in &mut queues {
            let pools = held.released.iter_mut().flatten().chain(&mut held.readers).chain([&mut held.all, &mut held.writers, &mut held.fenced, &mut held.told]);
            for pool in pools {
                pool.join = pool.join.filter(|&id| self.live(id));
                pool.fresh.retain(|&id| self.live(id));
            }
            held.loose.iter_mut().flatten().for_each(|loose| loose.retain(|&id| self.live(id)));
            held.walls.retain(|&mut (_, id)| self.live(id));
        }
        self.queues = queues;
        self.lists.clear();
        self.joined.clear();
        self.batches.clear();
        self.signals.clear();
        self.extra.clear();
    }

    pub(super) fn close(&mut self, key: usize) {
        if let Some(queue) = self.queues.iter_mut().find(|queue| queue.key == key && !queue.closed) {
            queue.closed = true;
        }
    }

    fn queue(&mut self, key: usize, home: usize) -> usize {
        if let Some(at) = self.queues.iter().position(|queue| queue.key == key && !queue.closed) {
            return at;
        }
        if self.queues.len() < QUEUES {
            self.queues.push(Queue::new(key, home));
            return self.queues.len() - 1;
        }
        let at = self.queues.iter().position(|queue| queue.closed).unwrap_or(QUEUES - 1);
        (self.queues[at].key, self.queues[at].home, self.queues[at].closed) = (key, home, false);
        at
    }

    pub(super) fn build(&mut self, costs: Costs, events: Vec<Event>, passed: &dyn Fn(VkSemaphore, u64) -> bool) {
        let events: Vec<_> = events
            .into_iter()
            .map(|event| match event {
                Event::List { key, lane, op, cmd, steps, strict } => {
                    let whole = steps.is_none();
                    self.lists.push(List { cmd, op, steps: steps.unwrap_or_default() });
                    (Event::List { key, lane, op, cmd, steps: None, strict }, whole)
                }
                event => (event, false),
            })
            .collect();
        self.collect();
        let mut next = 0;
        for (event, whole) in events {
            match event {
                Event::List { key, lane, cmd, strict, .. } => {
                    let list = next;
                    next += 1;
                    let queue = self.queue(key, lane);
                    let again = self.lists[..list].iter().any(|held| held.cmd == cmd);
                    if whole {
                        self.whole(queue, What::Whole(list as u32));
                    } else {
                        self.list(costs, queue, list, strict || again || self.blind);
                    }
                }
                Event::Staged { key, lane, copy } => {
                    let queue = self.queue(key, lane);
                    self.whole(queue, What::Staged(copy));
                }
                Event::Signal { key, lane, sem, value } => {
                    let queue = self.queue(key, lane);
                    self.signal(queue, sem, value);
                }
                Event::Fence { key, lane, fence, sem, value } => {
                    let queue = self.queue(key, lane);
                    let told = self.fences.iter().find(|&&(held, at, _)| held == sem && at >= value).map(|(_, _, told)| Arc::clone(told));
                    match told {
                        Some(told) => self.follow(queue, &told),
                        None if passed(sem, value) => {}
                        None => self.outside(queue, smallvec![(sem, value)], Some(fence)),
                    }
                }
                Event::Memory { key, lane, at, mut points, within } => {
                    let queue = self.queue(key, lane);
                    let told: SmallVec<[Arc<Snapshot>; 2]> =
                        [at, at.wrapping_add(4), at.wrapping_sub(4)].iter().filter_map(|at| self.marks.get(at)).cloned().collect();
                    points.retain(|&mut (sem, value)| !passed(sem, value));
                    for told in &told {
                        self.follow(queue, told);
                    }
                    if !told.is_empty() {
                        continue;
                    }
                    if within {
                        self.behind_all(queue);
                    }
                    if !points.is_empty() {
                        self.outside(queue, points, None);
                    }
                }
            }
        }
        self.kill();
        self.join(costs);
    }

    fn collect(&mut self) {
        let mut rows: Vec<(u64, u32, u32, u32)> = Vec::new();
        for (list, held) in self.lists.iter().enumerate() {
            rows.extend(held.steps.slots.iter().map(|&(at, step, slot)| (at, list as u32, step, slot)));
        }
        rows.sort_unstable();
        let lists = std::mem::take(&mut self.lists);
        let slot = |&(_, list, step, slot): &(u64, u32, u32, u32)| match &lists[list as usize].steps[step as usize] {
            Step::Pass(pass) => (&pass.uses.slots[slot as usize], pass.units),
            Step::Barrier(_) => unreachable!("only passes name descriptors"),
        };
        let mut run = 0;
        while run < rows.len() {
            let start = rows[run].0;
            let mut end = run;
            let mut bytes = 32;
            while let Some(row) = rows.get(end) {
                let apart = row.0 - start;
                if !apart.is_multiple_of(32) || apart > bytes as u64 || apart >= 32 * ROWS as u64 {
                    break;
                }
                bytes = bytes.max(apart as usize + 32);
                end += 1;
            }
            let mut now = [0u8; 32 * ROWS];
            let read = crumbs::peek(start, &mut now[..bytes]);
            for row in &rows[run..end] {
                let (held, units) = slot(row);
                let words: [u8; 32] = now[(row.0 - start) as usize..][..32].try_into().unwrap();
                let access = if read { bound::memory_of(&words) } else { None };
                if words == held.words && access == Some(held.access) {
                    continue;
                }
                sends::note(Note::Changed);
                let extra = self.extra.entry((row.1, row.2)).or_default();
                match access {
                    Some(access) => extra.spans.extend(access.span.filter(|&(_, bytes)| bytes != 0).map(|(start, bytes)| Use {
                        start,
                        end: start.saturating_add(bytes),
                        units,
                        write: held.write,
                        whole: false,
                    })),
                    None if held.write => extra.writes = extra.writes.with(units),
                    None => extra.reads = extra.reads.with(units),
                }
            }
            run = end;
        }
        for held in lists.iter().filter(|_| !rows.is_empty()) {
            for &(start, end) in held.steps.wrote.iter().map(|&at| &held.steps.ranges[at as usize]) {
                let first = rows.partition_point(|row| row.0 + 32 <= start);
                for row in rows[first..].iter().take_while(|row| row.0 < end) {
                    let (held, units) = slot(row);
                    let extra = self.extra.entry((row.1, row.2)).or_default();
                    let blurred = if held.write { &mut extra.writes } else { &mut extra.reads };
                    *blurred = blurred.with(units);
                    sends::note(Note::Aliased);
                }
            }
        }
        self.recheck(&lists);
        self.ranges.clear();
        self.parts.clear();
        self.known.clear();
        self.laid.clear();
        self.named.clear();
        self.names.clear();
        self.heads.clear();
        let (ranges, named) = (&mut self.ranges, &mut self.named);
        let mut name = |range: (u64, u64)| {
            *named.entry(range).or_insert_with(|| {
                ranges.push(range);
                ranges.len() as u32 - 1
            })
        };
        for held in &lists {
            self.heads.push(self.names.len());
            self.names.extend(held.steps.ranges.iter().map(|&range| name(range)));
        }
        for extra in self.extra.values_mut() {
            extra.ranges = extra.spans.iter().map(|span| name((span.start, span.end))).collect();
        }
        self.lists = lists;
        self.blind = um::keeps_views() && !self.titles.of(&self.ranges, &mut self.parts, &mut self.lost, PARTS);
        if self.blind {
            self.parts.clear();
            sends::note(Note::Original);
        }
        let mut parts = &self.parts[..];
        for (at, &range) in self.ranges.iter().enumerate() {
            let first = self.laid.len() as u32;
            spread(&mut parts, at, range, &mut self.laid);
            self.known.push(Range { first, end: self.laid.len() as u32, quiet: 0, lost: false });
        }
        self.strays = !self.lost.is_empty();
        for at in self.lost.drain(..) {
            self.known[at].lost = true;
            sends::note(Note::Original);
        }
    }

    fn recheck(&mut self, lists: &[List]) {
        let mut words: Vec<(u64, u32, u32)> = Vec::new();
        for (list, held) in lists.iter().enumerate() {
            words.extend(held.steps.words.iter().enumerate().map(|(word, &(at, _))| (at, list as u32, word as u32)));
        }
        if words.is_empty() {
            return;
        }
        words.sort_unstable();
        let mut changed: Vec<(u32, u32)> = Vec::new();
        let mut now = [0u8; WINDOW];
        let mut run = 0;
        while run < words.len() {
            let start = words[run].0;
            let mut end = run;
            let mut bytes = 4;
            while let Some(word) = words.get(end).filter(|word| word.0 <= start + bytes as u64 + NEARBY && word.0 - start <= (WINDOW - 4) as u64) {
                bytes = bytes.max((word.0 - start) as usize + 4);
                end += 1;
            }
            let read = crumbs::peek(start, &mut now[..bytes]);
            changed.extend(words[run..end].iter().filter_map(|&(at, list, word)| {
                let told = now[(at - start) as usize..][..4].try_into().unwrap();
                let same = read && u32::from_le_bytes(told) == lists[list as usize].steps.words[word as usize].1;
                (!same).then_some((list, word))
            }));
            run = end;
        }
        for held in lists {
            for &(start, end) in held.steps.wrote.iter().map(|&at| &held.steps.ranges[at as usize]) {
                let first = words.partition_point(|word| word.0 + 4 <= start);
                changed.extend(words[first..].iter().take_while(|word| word.0 < end).map(|&(_, list, word)| (list, word)));
            }
        }
        if changed.is_empty() {
            return;
        }
        changed.sort_unstable();
        changed.dedup();
        for of in changed.chunk_by(|a, b| a.0 == b.0) {
            let list = of[0].0;
            let steps = &lists[list as usize].steps;
            for &(_, step) in steps.by.iter().filter(|(word, _)| of.binary_search(&(list, *word)).is_ok()) {
                let Step::Pass(pass) = &steps[step as usize] else { continue };
                let extra = self.extra.entry((list, step)).or_default();
                let units = Units(pass.units.0 & SHADING.0);
                (extra.reads, extra.constants) = (extra.reads.with(units), extra.constants.with(units));
                if pass.uses.spans.iter().any(|span| span.write) {
                    extra.writes = extra.writes.with(units);
                }
                sends::note(Note::Changed);
                late(pass.program);
            }
        }
    }

    fn quiet(&mut self, range: usize) -> bool {
        let now = self.made.version();
        let Range { first, end, quiet, .. } = &mut self.known[range];
        if *quiet == now {
            return true;
        }
        let still = self.laid[*first as usize..*end as usize].iter().all(|part| !self.made.any(part.space, part.start, part.end));
        if still {
            *quiet = now;
        }
        still
    }

    fn visit(&mut self, range: usize, mut with: impl FnMut(&mut Self, &mut Part)) {
        for at in self.known[range].first as usize..self.known[range].end as usize {
            let mut part = self.laid[at];
            with(self, &mut part);
            self.laid[at] = part;
        }
    }

    fn find(&self, part: &mut Part) -> Option<u32> {
        if self.pieces.get(part.piece as usize).is_some_and(|piece| piece.is(part)) {
            return Some(part.piece);
        }
        let piece = self.memory.get(&(part.space, part.start)).copied().filter(|&at| self.pieces[at as usize].end == part.end)?;
        part.piece = piece;
        Some(piece)
    }

    fn keep(&mut self, piece: Piece) -> u32 {
        let key = (piece.space, piece.start);
        let at = match self.free.pop() {
            Some(at) => {
                self.pieces[at as usize] = piece;
                at
            }
            None => {
                self.pieces.push(piece);
                self.pieces.len() as u32 - 1
            }
        };
        self.memory.insert(key, at);
        at
    }

    fn drop_piece(&mut self, space: Space, start: u64) {
        if let Some(at) = self.memory.remove(&(space, start)) {
            self.pieces[at as usize] = Piece::default();
            self.free.push(at);
        }
    }

    fn tie(&mut self, id: u32, edge: Edge) {
        let edge = Edge { node: self.real(edge.node), ..edge };
        if edge.node == id {
            return;
        }
        let Some(source) = self.fact(edge.node).filter(|fact| !fact.over).map(|fact| fact.units) else { return };
        if edge.wait {
            if edge.stale == Stale::NONE && self.closure.has(id, edge.node) {
                return;
            }
            if self.fact(id).is_some_and(|fact| within(fact.units, after(edge.to))) {
                self.closure.follow(id, edge.node, within(source, before(edge.from)));
            }
        }
        let Some(node) = self.node_mut(id) else { return };
        let Some(held) = node.before.iter_mut().rev().take(16).find(|held| held.node == edge.node) else {
            node.before.push(edge);
            return;
        };
        let bytes = held.bytes.saturating_add(edge.bytes);
        *held = match (held.wait, edge.wait) {
            (true, true) => Edge { from: held.from.with(edge.from), to: held.to.with(edge.to), stale: held.stale.with(edge.stale), bytes, ..edge },
            (true, false) => Edge { bytes, ..*held },
            _ => Edge { bytes, ..edge },
        };
    }

    fn thin(&mut self, id: u32) {
        let Some(node) = self.node_mut(id) else { return };
        if node.before.len() < 2 {
            return;
        }
        let mut before = std::mem::take(&mut node.before);
        before.sort_unstable_by_key(|edge| Reverse(edge.node.wrapping_sub(self.base)));
        let mut kept = 0;
        for at in 0..before.len() {
            let edge = before[at];
            let cover = before[..kept].iter_mut().find(|held| {
                held.wait && self.closure.has(held.node, edge.node) && (!edge.wait || within(edge.to, held.to))
            });
            match cover {
                Some(held) => (held.stale, held.bytes) = (held.stale.with(edge.stale), held.bytes.saturating_add(edge.bytes)),
                None => {
                    before[kept] = edge;
                    kept += 1;
                }
            }
        }
        before.truncate(kept);
        if let Some(node) = self.node_mut(id) {
            node.before = before;
        }
    }

    fn meeting(&mut self, queue: usize, wait: bool, nodes: impl IntoIterator<Item = (u32, Units)>) -> u32 {
        let at = self.queues[queue].at.saturating_sub(1);
        let id = self.push(Node::new(What::Meet, queue, at));
        for (node, from) in nodes {
            self.tie(id, Edge { node, from, to: Units::ALL, stale: Stale::NONE, wait, bytes: 0 });
        }
        id
    }

    fn gather(&mut self, queue: usize, mark: Mark, part: fn(&Fact) -> Units, pick: impl Fn(&mut Queue) -> &mut Pool) -> Option<u32> {
        let mut pool = std::mem::take(pick(&mut self.queues[queue]));
        pool.fresh.retain(|&id| self.live(id));
        for &id in &pool.fresh {
            if mark != Mark::Nothing && let Some(fact) = self.fact_mut(id) {
                fact.seen |= mark == Mark::Read || fact.current > 0;
            }
        }
        let covers = |one: u32, other: u32| one == other || self.closure.has(one, other);
        pool.join = match (pool.join, pool.fresh.as_slice()) {
            (join, []) => join,
            (None, &[one]) => Some(one),
            (join, &[ref rest @ .., one]) if rest.iter().chain(&join).all(|&other| covers(one, other)) => Some(one),
            (join, fresh) => {
                let members: SmallVec<[(u32, Units); 16]> = fresh
                    .iter()
                    .rev()
                    .map(|&id| (id, self.fact(id).map_or(Units::ALL, part)))
                    .chain(join.map(|id| (id, Units::ALL)))
                    .collect();
                Some(self.meeting(queue, true, members))
            }
        };
        pool.fresh.clear();
        let join = pool.join;
        *pick(&mut self.queues[queue]) = pool;
        join
    }

    fn ordered(&self, queue: usize, to: Units, node: &Fact, from: Units) -> bool {
        let reach = &self.queues[queue].reach;
        each(to).any(|to| {
            let reach = &reach[to][usize::from(node.queue)];
            each(from).any(|from| node.at < reach[from])
        })
    }

    fn staled(&self, queue: usize, to: Units, node: &Fact) -> Stale {
        let stale = &self.queues[queue].stale;
        let source = usize::from(node.queue);
        each(to).flat_map(|to| (0..KINDS).filter(move |&kind| node.at < stale[to][kind][source])).fold(Stale::NONE, |all, kind| all.with(Stale(1 << kind)))
    }

    fn link(&mut self, held: Access, by: Reaching, wrote: bool, bytes: u64) -> bool {
        let Some(node) = self.fact(held.node) else { return true };
        let ordered = node.outside || self.ordered(by.queue, by.units, node, held.units);
        let stale = if ordered && wrote { self.staled(by.queue, by.units, node) } else { Stale::NONE };
        let (id, from, to, known) = node.tied;
        if ordered && id == by.id && within(held.units, from) && within(by.units, to) && stale.0 & !known.0 == 0 {
            return true;
        }
        if !ordered && !(held.units.meets(RASTER) && by.units.meets(RASTER)) {
            return false;
        }
        self.tie(by.id, Edge { node: held.node, from: held.units, to: by.units, stale, wait: ordered, bytes });
        if ordered && let Some(node) = self.fact_mut(held.node) {
            node.tied = if id == by.id { (id, from.with(held.units), to.with(by.units), known.with(stale)) } else { (by.id, held.units, by.units, stale) };
        }
        ordered
    }

    fn access(&self, node: u32, units: Units) -> Access {
        let (queue, at) = self.fact(node).map_or((0, 0), |held| (held.queue, if held.outside { 0 } else { held.at }));
        Access { node, units, queue, seen: false, at }
    }

    fn aim(&mut self, by: Reaching) {
        if self.aim.id == by.id && self.aim.units == by.units {
            return;
        }
        let mut until = [0; QUEUES];
        for to in each(by.units) {
            for (until, reach) in until.iter_mut().zip(&self.queues[by.queue].reach[to][..self.queues.len()]) {
                *until = reach.iter().fold(*until, |until, &at| until.max(at));
            }
        }
        self.aim = Aim { id: by.id, units: by.units, until, read: false };
    }

    fn beyond(&self, held: &Access, by: Reaching) -> bool {
        held.at != 0 && held.at >= self.aim.until[usize::from(held.queue)] && !(held.units.meets(RASTER) && by.units.meets(RASTER))
    }

    fn split(&mut self, space: Space, at: u64) {
        let Some((key, &index)) = self.memory.range(..(space, at)).next_back() else { return };
        let held = &mut self.pieces[index as usize];
        if key.0 != space || held.end <= at {
            return;
        }
        let right = Piece { start: at, ..held.clone() };
        held.end = at;
        for write in &right.writes {
            if let Some(fact) = self.facts.get_mut(write.node.wrapping_sub(self.base) as usize) {
                fact.current += 1;
            }
        }
        self.keep(right);
    }

    fn meet(&mut self, by: Reaching, piece: u32) -> bool {
        let at = piece as usize;
        let Piece { start, end, ref mut writes, .. } = self.pieces[at];
        let bytes = end - start;
        let mut writes = std::mem::take(writes);
        if writes.first().is_some_and(|held| !self.live(held.node)) {
            writes.retain(|held| self.live(held.node));
        }
        let mut mine = false;
        if by.write {
            let mut reads = std::mem::take(&mut self.pieces[at].reads);
            let mut units = by.units;
            reads.retain(|held| {
                if held.node == by.id {
                    units = units.with(held.units);
                    return false;
                }
                self.beyond(held, by) || self.live(held.node) && !self.link(*held, by, false, bytes)
            });
            writes.retain(|held| {
                if held.node == by.id {
                    held.units = held.units.with(units);
                    mine = true;
                    return true;
                }
                if self.beyond(held, by) {
                    return true;
                }
                let ordered = self.link(*held, by, true, bytes);
                if ordered && let Some(fact) = self.fact_mut(held.node) {
                    fact.current = fact.current.saturating_sub(1);
                    fact.seen |= !by.whole;
                }
                !ordered
            });
            if !mine {
                writes.push(self.access(by.id, units));
                self.facts[by.id.wrapping_sub(self.base) as usize].current += 1;
            }
            let alone = reads.is_empty() && writes.len() == 1;
            let piece = &mut self.pieces[at];
            (piece.made, piece.writes, piece.reads) = (true, writes, reads);
            return alone;
        }
        for held in &mut writes {
            if held.node == by.id {
                mine = true;
                continue;
            }
            if !std::mem::replace(&mut held.seen, true) && let Some(fact) = self.fact_mut(held.node) {
                fact.seen = true;
            }
            if !self.beyond(held, by) {
                self.link(*held, by, true, bytes);
            }
        }
        self.pieces[at].writes = writes;
        if !mine {
            self.read(at, by.id, by.units, bytes);
        }
        false
    }

    fn read(&mut self, piece: usize, id: u32, units: Units, bytes: u64) {
        let reads = &mut self.pieces[piece].reads;
        if let Some(last) = reads.last_mut() {
            if last.node == id {
                last.units = last.units.with(units);
                return;
            }
            let kin = (last.node, bytes);
            let node = &mut self.nodes[id.wrapping_sub(self.base) as usize];
            if bytes >= LEAST_KIN && node.kin.len() < MOST_KIN {
                node.kin.push(kin);
            }
        }
        if reads.len() >= 64 && reads.len().is_power_of_two() {
            let mut held = std::mem::take(reads);
            held.retain(|held| self.live(held.node));
            self.pieces[piece].reads = held;
        }
        let own = self.access(id, units);
        self.pieces[piece].reads.push(own);
    }

    fn pieces(&mut self, space: Space, start: u64, end: u64) -> (SmallVec<[u32; 16]>, SmallVec<[(u64, u64); 4]>) {
        self.split(space, start);
        self.split(space, end);
        let mut held = SmallVec::new();
        let mut gaps = SmallVec::new();
        let mut at = start;
        for (&(_, from), &piece) in self.memory.range((space, start)..(space, end)) {
            if at < from {
                gaps.push((at, from));
            }
            held.push(piece);
            at = self.pieces[piece as usize].end;
        }
        if at < end {
            gaps.push((at, end));
        }
        (held, gaps)
    }

    fn behind(&mut self, area: usize, of: Of, by: Reaching) {
        let log = std::mem::take(self.areas.all[area].log(of));
        *self.areas.all[area].log(of) = self.through(log, by, matches!(of, Of::Writes | Of::Wrote));
    }

    fn through(&mut self, mut log: Log, by: Reaching, wrote: bool) -> Log {
        if log.held().is_empty() {
            return log;
        }
        let at = log.view(by.queue, by.units, 0);
        let (found, mut slack) = self.sort(&mut log, at, by.id, wrote);
        if !(wrote && by.write && by.units.meets(RASTER)) {
            slack.clear();
        }
        slack.retain(|held| held.units.meets(RASTER));
        let view = &mut log.views[at];
        view.join = view.join.filter(|join| self.live(join.node));
        view.loose = view.loose.filter(|&id| self.live(id));
        view.join = match (view.join, found.as_slice()) {
            (join, []) => join,
            (None, &[one]) => Some(one),
            (join, _) => {
                let members = found.into_iter().rev().chain(join).map(|held| (held.node, held.units));
                let node = self.meeting(by.queue, true, members);
                Some(self.access(node, Units::ALL))
            }
        };
        view.loose = match (view.loose, slack.as_slice()) {
            (loose, []) => loose,
            (None, &[one]) => Some(one.node),
            (loose, _) => Some(self.meeting(by.queue, false, loose.into_iter().chain(slack.iter().map(|held| held.node)).map(|node| (node, Units::ALL)))),
        };
        if let Some(Access { node, units, .. }) = view.join {
            let mut stale = Stale::NONE;
            if wrote {
                let held = &self.queues[by.queue].stale;
                for (to, kind) in each(by.units).flat_map(|to| (0..KINDS).map(move |kind| (to, kind))) {
                    if view.oldest.iter().zip(&held[to][kind]).any(|(at, stale)| at < stale) {
                        stale = stale.with(Stale(1 << kind));
                    }
                }
            }
            self.tie(by.id, Edge { node, from: units, to: by.units, stale, wait: true, bytes: 0 });
        }
        if let Some(node) = view.loose {
            self.tie(by.id, Edge { node, from: Units::ALL, to: by.units, stale: Stale::NONE, wait: false, bytes: 0 });
        }
        log
    }

    fn anywhere(&mut self, by: Reaching, made: Units, unknown: Units) {
        let own = self.access(by.id, by.units);
        let mut held = std::mem::take(&mut self.everywhere);
        held.wrote = self.through(held.wrote, by, true);
        if !unknown.is_empty() {
            let by = Reaching { units: unknown, write: true, ..by };
            held.writes = self.through(held.writes, by, true);
            held.reads = self.through(held.reads, by, false);
            held.wrote.push(Access { units: unknown, ..own });
        }
        if !made.is_empty() {
            held.writes.push(Access { units: made, ..own });
        }
        held.reads.push(own);
        self.everywhere = held;
    }

    fn sort(&mut self, log: &mut Log, at: usize, own: u32, wrote: bool) -> (SmallVec<[Access; 8]>, SmallVec<[Access; 8]>) {
        let (mut found, mut slack) = (SmallVec::new(), SmallVec::new());
        let end = log.end();
        let next = std::mem::replace(&mut log.views[at].next, end);
        let mut view = std::mem::replace(&mut log.views[at], View::blank());
        for held in log.since(next) {
            let (queue, place) = (usize::from(held.queue), held.at);
            if wrote && held.node != own && let Some(fact) = self.fact_mut(held.node) {
                fact.seen |= fact.current > 0;
            }
            let known = view.late.iter().position(|late| late.queue == queue && late.units == held.units);
            let late = known.unwrap_or_else(|| {
                view.late.push(Late { queue, units: held.units, held: VecDeque::new(), known: 0 });
                view.late.len() - 1
            });
            view.late[late].held.push_back((held.node, place));
        }
        let turns = self.queues[view.queue].turns;
        let turned = std::mem::replace(&mut view.turns, turns) != turns;
        for late in &mut view.late {
            if late.held.is_empty() || !turned && late.known == late.held.len() {
                continue;
            }
            let reach = &self.queues[view.queue].reach;
            let until = each(view.units).flat_map(|to| each(late.units).map(move |from| (to, from))).map(|(to, from)| reach[to][late.queue][from]).max().unwrap_or(0);
            while let Some(&(node, place)) = late.held.front().filter(|&&(node, place)| node != own && (place < until || place == 0)) {
                late.held.pop_front();
                late.known = late.known.saturating_sub(1);
                if self.live(node) {
                    view.oldest[late.queue] = view.oldest[late.queue].min(place);
                    found.push(self.access(node, late.units));
                }
            }
            while let Some(&(node, _)) = late.held.get(late.known).filter(|&&(node, _)| node != own) {
                late.known += 1;
                slack.push(self.access(node, late.units));
            }
        }
        log.views[at] = view;
        (found, slack)
    }

    fn area(&mut self, space: Space, start: u64, end: u64) -> Option<usize> {
        if let Some(area) = self.areas.exact(space, start, end) {
            return Some(area);
        }
        if self.memory.range((space, start)..(space, end)).take(CROWDED + 1).count() <= CROWDED {
            return None;
        }
        let area = self.areas.add(space, start, end);
        self.recall(area, Of::Writes, Of::Wrote, |held| &held.writes);
        Some(area)
    }

    fn over(&self, space: Space, start: u64, end: u64) -> impl Iterator<Item = &Piece> {
        let piece = |(_, &at): (_, &u32)| &self.pieces[at as usize];
        let first = self.memory.range(..(space, start)).next_back().map(piece).filter(|held| held.space == space && held.end > start);
        first.into_iter().chain(self.memory.range((space, start)..(space, end)).map(piece))
    }

    fn recall(&mut self, area: usize, into: Of, wide: Of, part: for<'a> fn(&'a Piece) -> &'a [Access]) {
        let &Area { space, start, end, .. } = &self.areas.all[area];
        let mut all: Vec<Access> = self.over(space, start, end).flat_map(part).copied().collect();
        for at in self.areas.meeting(space, start, end).into_iter().filter(|&at| at != area) {
            all.extend_from_slice(self.areas.all[at].held(wide));
        }
        all.retain(|held| self.live(held.node));
        all.sort_unstable_by_key(|held| (held.node.wrapping_sub(self.base), held.units.0));
        all.dedup_by(|next, held| {
            let same = next.node == held.node;
            if same {
                held.units = held.units.with(next.units);
            }
            same
        });
        let area = &mut self.areas.all[area];
        area.made |= into == Of::Writes && !all.is_empty();
        all.into_iter().for_each(|held| area.log(into).push(held));
    }

    fn touch(&mut self, by: Reaching, part: &mut Part) {
        let Part { space, start, end, .. } = *part;
        self.aim(by);
        let own = self.access(by.id, by.units);
        if by.write && *part.young.get_or_insert_with(|| self.made.note(space, start, end)) && !std::mem::replace(&mut self.aim.read, true) {
            let reads = std::mem::take(&mut self.everywhere.reads);
            self.everywhere.reads = self.through(reads, by, false);
        }
        let area = match self.find(part) {
            Some(piece) => {
                self.meet(by, piece);
                None
            }
            None => {
                let area = self.area(space, start, end);
                if area.is_none() {
                    self.cut(by, space, start, end);
                }
                area
            }
        };
        match area {
            Some(area) if by.write => {
                if !self.areas.all[area].tracks {
                    self.areas.all[area].tracks = true;
                    self.recall(area, Of::Near, Of::Reads, |held| &held.reads);
                }
                [Of::Writes, Of::Reads, Of::Near].into_iter().for_each(|of| self.behind(area, of, by));
                self.areas.all[area].log(Of::Wrote).push(own);
                self.facts[by.id.wrapping_sub(self.base) as usize].current += 1;
            }
            Some(area) => {
                self.behind(area, Of::Writes, by);
                self.areas.all[area].log(Of::Reads).push(own);
            }
            None => {}
        }
        for other in self.areas.meeting(space, start, end) {
            let tracks = self.areas.all[other].tracks;
            if !by.write && !tracks {
                continue;
            }
            if area.is_none() && tracks {
                self.behind(other, Of::Wrote, by);
            }
            if by.write {
                if area.is_none() {
                    self.behind(other, Of::Reads, by);
                }
                self.areas.all[other].made = true;
                self.areas.all[other].log(Of::Writes).push(own);
            } else if area != Some(other) {
                self.areas.all[other].log(Of::Near).push(own);
            }
        }
    }

    fn cut(&mut self, by: Reaching, space: Space, start: u64, end: u64) {
        let (held, gaps) = self.pieces(space, start, end);
        let mut alone = by.write;
        for &piece in &held {
            alone &= self.meet(by, piece);
        }
        let own = self.access(by.id, by.units);
        let at = by.id.wrapping_sub(self.base) as usize;
        if alone && held.len() + gaps.len() > 1 {
            for &piece in &held {
                self.drop_piece(space, self.pieces[piece as usize].start);
            }
            self.facts[at].current = self.facts[at].current.saturating_sub(held.len() as u32) + 1;
            self.keep(Piece { space, start, end, made: true, writes: smallvec![own], reads: Vec::new() });
            return;
        }
        for (start, end) in gaps {
            let (writes, reads) = if by.write { (smallvec![own], Vec::new()) } else { (SmallVec::new(), vec![own]) };
            self.facts[at].current += u32::from(by.write);
            self.keep(Piece { space, start, end, made: by.write, writes, reads });
        }
    }

    fn read_by(&mut self, reader: Access, part: &mut Part) {
        let Part { space, start, end, .. } = *part;
        if !self.made.any(space, start, end) {
            self.everywhere.reads.push(reader);
            return;
        }
        let whole = self.find(part);
        let area = if whole.is_some() { None } else { self.area(space, start, end) };
        for at in self.areas.meeting(space, start, end) {
            let other = &mut self.areas.all[at];
            if area == Some(at) {
                other.log(Of::Reads).push(reader);
            } else if other.tracks {
                other.log(Of::Near).push(reader);
            }
        }
        if area.is_some() {
            return;
        }
        let (held, gaps) = match whole {
            Some(piece) => (smallvec![piece], SmallVec::new()),
            None => self.pieces(space, start, end),
        };
        for piece in held {
            let reads = &mut self.pieces[piece as usize].reads;
            if reads.last().is_none_or(|last| last.node != reader.node) {
                reads.push(reader);
            }
        }
        for (start, end) in gaps {
            self.keep(Piece { space, start, end, made: false, writes: SmallVec::new(), reads: vec![reader] });
        }
    }

    fn free(&mut self, area: usize, of: Of, queue: usize, freed: [[bool; 2]; 3]) {
        let log = std::mem::take(self.areas.all[area].log(of));
        *self.areas.all[area].log(of) = self.freed(log, queue, freed);
    }

    fn freed(&mut self, mut log: Log, queue: usize, freed: [[bool; 2]; 3]) -> Log {
        if log.held().is_empty() {
            return log;
        }
        for (slot, unit) in SHADERS.into_iter().enumerate() {
            for class in [READS, CONSTANTS].into_iter().filter(|&class| freed[slot][class]) {
                let at = log.view(queue, unit, 1 + class as u8);
                let (found, _) = self.sort(&mut log, at, 0, false);
                found.into_iter().for_each(|held| self.queues[queue].released[slot][class].push(held.node));
            }
        }
        log
    }

    fn release(&mut self, queue: usize, freed: [[bool; 2]; 3], part: &mut Part) {
        let Part { space, start, end, .. } = *part;
        let mut writes = SmallVec::<[Access; 8]>::new();
        if let Some(piece) = self.find(part) {
            writes.extend_from_slice(&self.pieces[piece as usize].writes);
        } else if let Some(area) = self.area(space, start, end) {
            self.free(area, Of::Writes, queue, freed);
            return;
        } else {
            for write in self.over(space, start, end).flat_map(|held| &held.writes) {
                if !writes.iter().rev().take(4).any(|held| held.node == write.node) {
                    writes.push(*write);
                }
            }
        }
        for area in self.areas.meeting(space, start, end) {
            if self.areas.all[area].tracks {
                self.free(area, Of::Wrote, queue, freed);
            }
        }
        for write in writes {
            for (slot, unit) in SHADERS.into_iter().enumerate().filter(|(slot, _)| freed[*slot].contains(&true)) {
                if !self.fact(write.node).is_some_and(|node| !node.over && self.ordered(queue, unit, node, write.units)) {
                    continue;
                }
                for class in [READS, CONSTANTS].into_iter().filter(|&class| freed[slot][class]) {
                    self.queues[queue].released[slot][class].push(write.node);
                }
            }
        }
    }

    fn order(&mut self, queue: usize, ask: &Ask) {
        let (from, to) = (before(ask.from), after(ask.to));
        let known = self.queues.len();
        let held = &mut self.queues[queue];
        held.turns += 1;
        let at = held.at;
        let mut joined: Reach = [[0; UNITS]; QUEUES];
        for from in each(from) {
            furthest(&mut joined[..known], &held.reach[from][..known]);
        }
        for from in each(from) {
            joined[queue][from] = at;
        }
        for to in each(to) {
            furthest(&mut held.reach[to][..known], &joined[..known]);
            held.refresh(queue, known, to, (0..KINDS).filter(|kind| ask.stale.0 >> kind & 1 != 0), at);
        }
    }

    fn ask(&mut self, queue: usize, Asked { ask, again, .. }: &Asked, range: Option<usize>) {
        if !again {
            self.order(queue, ask);
        }
        let to = after(ask.to);
        let whole = ask.stale == Stale::NONE || ask.stale.0 & Stale::TEXTURE.0 != 0;
        let freed = SHADERS.map(|unit| {
            let reads = whole || unit == Units::COMPUTE && ask.stale.0 & Stale::DATA.0 != 0;
            [to.meets(unit) && reads, to.meets(unit) && ask.stale.0 & Stale::CONSTANT.0 != 0]
        });
        if let Some(range) = range.filter(|&range| !self.known[range].lost) {
            if freed.as_flattened().contains(&true) && !self.everywhere.wrote.held().is_empty() {
                let wrote = std::mem::take(&mut self.everywhere.wrote);
                self.everywhere.wrote = self.freed(wrote, queue, freed);
            }
            let quiet = self.quiet(range);
            if !quiet && ask.memory != Some(STRUCTURES) && freed.as_flattened().contains(&true) {
                self.visit(range, |frame, part| frame.release(queue, freed, part));
            }
            for (slot, unit) in SHADERS.into_iter().enumerate().filter(|(_, unit)| ask.from.meets(*unit)) {
                if let Some(node) = self.gather(queue, Mark::Nothing, |node| node.units, |queue| &mut queue.readers[slot]) {
                    let reader = self.access(node, unit);
                    self.visit(range, |frame, part| frame.read_by(reader, part));
                }
            }
            return;
        }
        if range.is_none() && ask.memory.is_some_and(|memory| memory != EVERYTHING) {
            return;
        }
        for (slot, unit) in SHADERS.into_iter().enumerate() {
            for class in [READS, CONSTANTS].into_iter().filter(|&class| freed[slot][class]) {
                let mut loose = std::mem::take(&mut self.queues[queue].loose[slot][class]);
                let mut found = SmallVec::<[u32; 16]>::new();
                loose.retain(|&id| {
                    let Some(node) = self.fact(id).filter(|node| !node.over) else { return false };
                    let ordered = self.ordered(queue, unit, node, node.made);
                    if ordered {
                        found.push(id);
                    }
                    !ordered
                });
                self.queues[queue].loose[slot][class] = loose;
                found.into_iter().for_each(|id| self.queues[queue].released[slot][class].push(id));
            }
            if ask.memory.is_some() && ask.from.meets(unit)
                && let Some(node) = self.gather(queue, Mark::Nothing, |node| node.units, |queue| &mut queue.readers[slot])
            {
                self.queues[queue].fenced.push(node);
            }
        }
    }

    fn walls(&self, queue: usize, units: Units) -> impl Iterator<Item = Edge> + use<> {
        let walls = self.queues[queue].walls.clone();
        walls.into_iter().map(move |(_, node)| Edge { node, from: Units::ALL, to: units, stale: EVERY, wait: true, bytes: 0 })
    }

    fn all(&mut self, queue: usize, units: Units, stale: Stale, wait: bool) -> Option<Edge> {
        let node = self.gather(queue, Mark::Nothing, |node| node.units, |queue| &mut queue.all)?;
        Some(Edge { node, from: Units::ALL, to: units, stale, wait, bytes: 0 })
    }

    fn tied(&mut self, node: Node, links: impl IntoIterator<Item = Edge>) -> u32 {
        let id = self.push(node);
        for edge in links {
            self.tie(id, edge);
        }
        id
    }

    fn wall(&mut self, queue: usize, id: u32) {
        for id in std::mem::take(&mut self.queues[queue].writers).fresh {
            if let Some(fact) = self.fact_mut(id) {
                fact.seen |= fact.current > 0;
            }
        }
        let known = self.queues.len();
        let held = &mut self.queues[queue];
        held.turns += 1;
        let at = held.at;
        for unit in 0..UNITS {
            held.reach[unit][queue] = [at; UNITS];
            held.refresh(queue, known, unit, 0..KINDS, at);
        }
        held.walls = smallvec![(queue as u8, id)];
        held.released = Default::default();
        held.readers = Default::default();
        held.loose.iter_mut().flatten().for_each(Vec::clear);
        held.fenced = Pool::default();
        held.writers = Pool::of(id);
        held.told = Pool::of(id);
    }

    fn whole(&mut self, queue: usize, what: What) {
        let home = self.queues[queue].home;
        let last = &self.queues[queue].all;
        let chained = match (last.join, last.fresh.as_slice()) {
            (Some(one), []) | (None, &[one]) => {
                self.node(one).is_some_and(|node| matches!(node.what, What::Whole(_)) && usize::from(node.home) == home)
            }
            _ => false,
        };
        let links: SmallVec<[Edge; 8]> = self.all(queue, Units::ALL, EVERY, !chained).into_iter().chain(self.walls(queue, Units::ALL).filter(|_| !chained)).collect();
        let at = self.queues[queue].at;
        let id = self.tied(Node { home: home as u8, ns: 100_000, ..Node::new(what, queue, at) }, links);
        self.queues[queue].all = Pool::of(id);
        self.queues[queue].at += 1;
        self.wall(queue, id);
    }

    fn list(&mut self, costs: Costs, queue: usize, list: usize, strict: bool) {
        let steps = Arc::clone(&self.lists[list].steps);
        let home = self.queues[queue].home as u8;
        let head = self.heads[list];
        for act in &steps.acts {
            let run = match act {
                Act::Asks(asks) => {
                    for asked in &steps.asks[asks.clone()] {
                        let range = (asked.range != NONE).then(|| self.names[head + asked.range as usize] as usize);
                        self.ask(queue, asked, range);
                    }
                    continue;
                }
                Act::Run(run) => run,
            };
            let named = &steps.named[run.named.clone()];
            let alone = run.steps.len() == 1;
            let mut changed = false;
            let Run { kind, mut unknown, mut reads, mut constants, mut units, mut made, mut bytes, .. } = *run;
            let mut added = SmallVec::<[Named; 4]>::new();
            if !self.extra.is_empty() {
                for step in run.steps.clone() {
                    let Some(extra) = self.extra.remove(&(list as u32, step as u32)) else { continue };
                    changed = true;
                    unknown = unknown.with(extra.writes);
                    reads = reads.with(extra.reads);
                    constants = constants.with(extra.constants);
                    for (span, &range) in extra.spans.iter().zip(&extra.ranges) {
                        units = units.with(span.units);
                        bytes = bytes.saturating_add(span.end - span.start);
                        if span.write {
                            made = made.with(span.units);
                        }
                        added.push(Named { range, units: span.units, write: span.write, whole: span.whole });
                    }
                }
            }
            if self.strays {
                let own = named.iter().map(|held| Named { range: self.names[head + held.range as usize], ..*held });
                for held in own.chain(added.iter().copied()).filter(|held| self.known[held.range as usize].lost) {
                    let blurred = if held.write { &mut unknown } else { &mut reads };
                    *blurred = blurred.with(held.units);
                }
            }
            let wall = strict || kind == Kind::Wall && !unknown.is_empty();
            made = made.with(unknown);
            reads = reads.with(unknown);
            units = units.with(reads).with(constants);
            let mut links = SmallVec::<[Edge; 8]>::new();
            let last = wall || kind == Kind::Wall;
            if last {
                links.extend(self.all(queue, units, if wall { EVERY } else { Stale::NONE }, true));
            }
            links.extend(self.walls(queue, units));
            if !made.is_empty()
                && let Some(node) = self.gather(queue, Mark::Nothing, |node| node.units, |queue| &mut queue.fenced)
            {
                links.push(Edge { node, from: Units::ALL, to: made, stale: Stale::NONE, wait: true, bytes: 0 });
            }
            for (class, units, stale) in [(READS, reads, SEEN), (CONSTANTS, constants, Stale::CONSTANT)] {
                for (slot, to) in shading(units) {
                    if let Some(node) = self.gather(queue, Mark::Read, |node| node.made, |queue| &mut queue.released[slot][class]) {
                        links.push(Edge { node, from: Units::ALL, to, stale, wait: true, bytes: 0 });
                    }
                }
            }
            let at = self.queues[queue].at;
            let Cost { ns, guess, keys, load } = costs.told(&run.guess);
            let what = match alone {
                true => What::Pass { list: list as u32, step: run.steps.start as u32 },
                false => {
                    let parts = run.steps.clone().map(|at| Member::Step(at as u32)).collect();
                    self.batches.push(Batch { list: list as u32, rough: changed || strict, parts });
                    What::Batch(self.batches.len() as u32 - 1)
                }
            };
            let node = Node {
                home,
                free: matches!(kind, Kind::Compute | Kind::Build) && !units.meets(Units(Units::DRAWS.0 & !Units::FRONT.0)) && !strict,
                kind,
                units,
                made,
                ns,
                guess,
                keys,
                load,
                bytes,
                fleeting: alone && !wall && unknown.is_empty() && !made.is_empty() && matches!(kind, Kind::Draws | Kind::Compute | Kind::Copy | Kind::Clear),
                rough: changed || strict || !alone,
                program: run.program,
                place: run.place,
                ..Node::new(what, queue, at)
            };
            let id = self.tied(node, links);
            self.anywhere(Reaching { id, queue, units, write: false, whole: false }, made, unknown);
            for (at, held) in named.iter().chain(&added).enumerate() {
                let range = if at < named.len() { self.names[head + held.range as usize] } else { held.range } as usize;
                if self.strays && self.known[range].lost {
                    continue;
                }
                let by = Reaching { id, queue, units: held.units, write: held.write, whole: held.whole };
                if by.write || !self.quiet(range) {
                    self.visit(range, |frame, part| frame.touch(by, part));
                }
            }
            self.thin(id);
            let held = &mut self.queues[queue];
            held.at += 1;
            if last {
                held.all = Pool::of(id);
            } else {
                held.all.push(id);
            }
            for (slot, _) in shading(reads.with(constants)) {
                held.readers[slot].push(id);
            }
            if !made.is_empty() {
                held.writers.push(id);
                held.loose.iter_mut().flatten().for_each(|loose| loose.push(id));
            }
            if wall {
                self.wall(queue, id);
            }
            if let Some(mark) = run.mark {
                let told = Arc::new(self.snapshot(queue, id));
                self.marks.insert(mark, told);
            }
        }
    }

    fn snapshot(&mut self, queue: usize, node: u32) -> Snapshot {
        for slot in 0..SHADERS.len() {
            if let Some(readers) = self.gather(queue, Mark::Nothing, |node| node.units, |queue| &mut queue.readers[slot]) {
                self.queues[queue].told.push(readers);
            }
        }
        let writers = self.gather(queue, Mark::Shown, |node| node.made, |queue| &mut queue.writers);
        let readers = self.gather(queue, Mark::Nothing, |node| node.units, |queue| &mut queue.told);
        let held = &self.queues[queue];
        let mut reach: Box<Reach> = Box::new([[0; UNITS]; QUEUES]);
        for from in held.reach.iter() {
            furthest(&mut reach[..], &from[..]);
        }
        reach[queue] = [held.at; UNITS];
        Snapshot { node, reach, writers, readers, walls: held.walls.clone() }
    }

    fn signal(&mut self, queue: usize, sem: VkSemaphore, value: u64) {
        self.signals.push((sem, value));
        let index = self.signals.len() as u32 - 1;
        let mut links: SmallVec<[Edge; 8]> = self.all(queue, Units::ALL, Stale::NONE, true).into_iter().collect();
        let last = self.fences.iter().rev().find(|(held, ..)| *held == sem).map(|(_, _, told)| told.node);
        links.extend(last.map(|node| Edge { node, from: Units::ALL, to: Units::ALL, stale: Stale::NONE, wait: true, bytes: 0 }));
        let (home, at) = (self.queues[queue].home, self.queues[queue].at);
        let id = self.tied(Node { home: home as u8, made: Units::NONE, ..Node::new(What::Signal(index), queue, at) }, links);
        self.queues[queue].all = Pool::of(id);
        self.queues[queue].at += 1;
        let told = self.snapshot(queue, id);
        self.fences.push_back((sem, value, Arc::new(told)));
    }

    fn follow(&mut self, queue: usize, told: &Snapshot) {
        let known = self.queues.len();
        let held = &mut self.queues[queue];
        held.turns += 1;
        let own = told.reach[queue].iter().copied().max().unwrap_or(0);
        for unit in 0..UNITS {
            furthest(&mut held.reach[unit][..], &told.reach[..]);
            held.refresh(queue, known, unit, 0..KINDS, own);
        }
        if let Some(writers) = told.writers {
            held.released.iter_mut().flatten().for_each(|pool| pool.push(writers));
            held.writers.push(writers);
        }
        if let Some(readers) = told.readers {
            held.fenced.push(readers);
            held.told.push(readers);
        }
        for &(from, wall) in &told.walls {
            held.walled(from, wall);
        }
        held.all.push(told.node);
    }

    fn outside(&mut self, queue: usize, points: SmallVec<[(VkSemaphore, u64); 2]>, kept: Option<FenceRef>) {
        let at = self.queues[queue].at.saturating_sub(1);
        let id = self.push(Node::new(What::Outside(points, kept), queue, at));
        let held = &mut self.queues[queue];
        held.walled(OUTSIDE, id);
        held.all.push(id);
        held.writers.push(id);
        held.told.push(id);
    }

    fn behind_all(&mut self, queue: usize) {
        for other in 0..self.queues.len() {
            if other == queue {
                continue;
            }
            if let Some(node) = self.gather(other, Mark::Nothing, |node| node.units, |queue| &mut queue.all) {
                let told = self.snapshot(other, node);
                self.follow(queue, &told);
                self.queues[queue].walled(OUTSIDE, node);
            }
        }
    }

    pub(super) fn shown(&mut self, key: usize, home: usize, lane: usize, (sem, value): (VkSemaphore, u64), memory: Option<Vec<(u64, u64)>>) {
        let queue = self.queue(key, home);
        let at = self.queues[queue].at;
        let sent = Some(Sent { lane, value, told: Units::NONE, queues: 0 });
        let id = self.push(Node { home: lane as u8, sent, ..Node::new(What::Outside(smallvec![(sem, value)], None), queue, at) });
        self.queues[queue].at += 1;
        let (mut parts, mut lost) = (Vec::new(), Vec::new());
        let named = memory.filter(|memory| !um::keeps_views() || self.titles.of(memory, &mut parts, &mut lost, PARTS) && lost.is_empty());
        let Some(memory) = named else {
            self.queues[queue].all = Pool::of(id);
            self.wall(queue, id);
            return;
        };
        self.queues[queue].all.push(id);
        self.queues[queue].told.push(id);
        let (mut parts, mut laid) = (&parts[..], Vec::new());
        memory.iter().enumerate().for_each(|(at, &range)| spread(&mut parts, at, range, &mut laid));
        for mut part in laid {
            self.read_by(self.access(id, Units::ALL), &mut part);
        }
    }

    fn window(&self) -> std::ops::Range<usize> {
        self.first.wrapping_sub(self.base) as usize..self.nodes.len()
    }

    fn kill(&mut self) {
        for at in self.window() {
            if self.nodes[at].fleeting && !self.facts[at].seen && self.facts[at].current == 0 {
                self.nodes[at].what = What::Meet;
                sends::note(Note::Removed);
            }
        }
    }

    fn dense(&self) -> Dense {
        let first = self.window().start;
        let count = self.nodes.len() - first;
        let words = count.div_ceil(64);
        let mut left = vec![0u32; count];
        let mut next: Vec<SmallVec<[u32; 4]>> = vec![SmallVec::new(); count];
        for at in 0..count {
            for edge in &self.nodes[first + at].before {
                let near = edge.node.wrapping_sub(self.first) as usize;
                if near < count {
                    next[near].push(at as u32);
                    left[at] += 1;
                }
            }
        }
        let turn = |at: usize| Reverse((self.nodes[first + at].turn, at as u32));
        let mut ready: BinaryHeap<_> = (0..count).filter(|&at| left[at] == 0).map(turn).collect();
        let mut sets = vec![0u64; count * words];
        let mut flat: Vec<SmallVec<[u32; 6]>> = vec![SmallVec::new(); count];
        let mut placed = vec![0u32; count];
        let mut dense = vec![u32::MAX; count];
        let mut chosen = Vec::<u32>::with_capacity(count);
        let mut near = Vec::with_capacity(count);
        let mut mine = vec![0u64; words];
        let mut found = Vec::<u32>::new();
        let mut turns = 0;
        while let Some(Reverse((_, at))) = ready.pop() {
            let at = at as usize;
            turns += 1;
            placed[at] = turns;
            found.clear();
            for edge in &self.nodes[first + at].before {
                let near = edge.node.wrapping_sub(self.first) as usize;
                if near >= count {
                    continue;
                }
                if self.nodes[first + near].unreal() { found.extend(&flat[near]) } else { found.push(near as u32) }
            }
            found.sort_unstable_by_key(|&near| Reverse(placed[near as usize]));
            found.dedup();
            mine.fill(0);
            let mut kept = SmallVec::<[u32; 6]>::new();
            for &near in &found {
                let (word, bit) = (near as usize / 64, near % 64);
                if mine[word] >> bit & 1 != 0 {
                    continue;
                }
                for (mine, other) in mine.iter_mut().zip(&sets[near as usize * words..]) {
                    *mine |= other;
                }
                mine[word] |= 1 << bit;
                kept.push(near);
            }
            sets[at * words..][..words].copy_from_slice(&mine);
            if !self.nodes[first + at].unreal() {
                dense[at] = chosen.len() as u32;
                chosen.push(at as u32);
                let mut before: SmallVec<[u32; 6]> = kept.iter().map(|&near| dense[near as usize]).collect();
                before.sort_unstable();
                near.push(before);
            }
            flat[at] = kept;
            for &later in &next[at] {
                left[later as usize] -= 1;
                if left[later as usize] == 0 {
                    ready.push(turn(later as usize));
                }
            }
        }
        Dense { words, sets, chosen, near }
    }

    fn candidate<'a>(&'a self, dense: &Dense, blank: &'a Pass, at: usize) -> &'a Pass {
        let node = &self.nodes[self.window().start + dense.chosen[at] as usize];
        if node.kind == Kind::Wall || node.rough { blank } else { self.pass(node).unwrap_or(blank) }
    }

    fn fate(&self, dense: &Dense, at: usize, memory: (u64, u64)) -> fuse::Fate {
        let node = &self.nodes[self.window().start + dense.chosen[at] as usize];
        let known = match node.what {
            What::Pass { .. } | What::Joined(_) => !node.rough,
            What::Batch(at) => self.batches.get(at as usize).is_some_and(|batch| !batch.rough),
            _ => false,
        };
        if !known || node.kind == Kind::Wall {
            return fuse::Fate::Needed;
        }
        fuse::Fate::after(self.passes(node).map(|pass| &pass.uses), memory)
    }

    fn join_batches(&mut self) {
        for at in 0..self.batches.len() {
            let Batch { list, rough, parts } = &self.batches[at];
            if *rough {
                continue;
            }
            let steps: Vec<u32> = parts.iter().filter_map(|part| if let Member::Step(step) = part { Some(*step) } else { None }).collect();
            let blank = Pass::blank();
            let joins = fuse::joins(steps.len(), |at| self.step(*list, steps[at]).unwrap_or(&blank), |_| &[], |_, _| fuse::Fate::Needed);
            for fuse::Join { members, pass } in joins {
                sends::note(Note::Fused);
                self.joined.push(pass);
                let parts = &mut self.batches[at].parts;
                let mut lead = Some(Member::Joined(self.joined.len() as u32 - 1));
                parts.retain_mut(|part| match part {
                    Member::Step(step) if members.iter().any(|&member| steps[member as usize] == *step) => match lead.take() {
                        Some(joined) => {
                            *part = joined;
                            true
                        }
                        None => false,
                    },
                    _ => true,
                });
            }
        }
    }

    fn join(&mut self, costs: Costs) {
        self.join_batches();
        let blank = Pass::blank();
        let mut dense = self.dense();
        let count = dense.chosen.len();
        let mut stretches = hits::stretches(count, |at| self.candidate(&dense, &blank, at), |at| &dense.near[at][..]);
        stretches.extend(order::stretches(count, |at| self.candidate(&dense, &blank, at)));
        if !stretches.is_empty() {
            for stretch in stretches {
                self.contract(costs, &dense, &stretch.members, stretch.chain);
            }
            self.rename();
            dense = self.dense();
        }
        let joins = fuse::joins(
            dense.chosen.len(),
            |at| self.candidate(&dense, &blank, at),
            |at| &dense.near[at][..],
            |at, memory| self.fate(&dense, at, memory),
        );
        if !joins.is_empty() {
            for join in joins {
                self.contract(costs, &dense, &join.members, vec![join.pass]);
            }
            self.rename();
        }
    }

    fn contract(&mut self, costs: Costs, dense: &Dense, members: &[u32], chain: Vec<Pass>) {
        if members.is_empty() || chain.is_empty() {
            return;
        }
        sends::note(Note::Fused);
        let first = self.window().start;
        let words = dense.words;
        let known = dense.sets.len() / words;
        let members: SmallVec<[usize; 8]> = members.iter().map(|&at| dense.chosen[at as usize] as usize).collect();
        let mut inside = vec![0u64; words];
        for &at in &members {
            inside[at / 64] |= 1 << (at % 64);
        }
        let mut before = SmallVec::<[Edge; 4]>::new();
        let mut kin = SmallVec::<[(u32, u64); 4]>::new();
        for &at in &members {
            let node = &self.nodes[first + at];
            kin.extend(node.kin.iter().copied());
            let mut left: SmallVec<[Edge; 16]> = node.before.iter().copied().collect();
            while let Some(edge) = left.pop() {
                let near = edge.node.wrapping_sub(self.first) as usize;
                if near < known {
                    if inside[near / 64] >> (near % 64) & 1 != 0 {
                        continue;
                    }
                    let set = &dense.sets[near * words..][..words];
                    if matches!(self.nodes[first + near].what, What::Meet) && set.iter().zip(&inside).any(|(a, b)| a & b != 0) {
                        left.extend(self.nodes[first + near].before.iter().map(|held| Edge { node: held.node, from: held.from, ..edge }));
                        continue;
                    }
                }
                before.push(edge);
            }
        }
        let bytes = members.iter().map(|&at| self.nodes[first + at].bytes).max().unwrap_or(0);
        let last = members.iter().map(|&at| &self.nodes[first + at]).max_by_key(|node| node.turn).unwrap();
        let (home, free, queue, place, turn) = (last.home, last.free, usize::from(last.queue), last.at, last.turn);
        let mut id = None;
        if chain.len() > 1 {
            for edge in before.iter_mut().filter(|edge| edge.to.meets(Units::FRONT)) {
                (edge.to, edge.stale) = (edge.to.with(Units::COMPUTE), edge.stale.with(Stale::DATA));
            }
        }
        for pass in chain {
            let units = pass.units.with(pass.uses.units());
            if let Some(node) = id {
                before.push(Edge {
                    node,
                    from: Units::COMPUTE,
                    to: both(units, Units::FRONT.with(Units::COMPUTE)),
                    stale: Stale::DATA.with(Stale::INDIRECT).with(Stale::CONSTANT),
                    wait: true,
                    bytes: 0,
                });
            }
            let made = pass.uses.spans.iter().filter(|span| span.write).fold(pass.uses.unnamed_writes, |all, span| all.with(span.units));
            let Cost { ns, guess, keys, load } = costs.of(&pass);
            let node = Node {
                home,
                free,
                kind: pass.kind,
                units,
                made,
                before: std::mem::take(&mut before),
                kin: std::mem::take(&mut kin),
                ns,
                guess,
                keys,
                load,
                bytes,
                turn,
                program: pass.program,
                place: pass.place,
                ..Node::new(What::Joined(self.joined.len() as u32), queue, place)
            };
            self.joined.push(pass);
            id = Some(self.push(node));
        }
        for &at in &members {
            self.facts[first + at].merged = true;
            let node = &mut self.nodes[first + at];
            (node.what, node.before) = (What::Merged(id.unwrap()), SmallVec::new());
        }
    }

    fn rename(&mut self) {
        for at in self.window() {
            let mut before = std::mem::take(&mut self.nodes[at].before);
            let id = self.base.wrapping_add(at as u32);
            before.iter_mut().for_each(|edge| edge.node = self.real(edge.node));
            before.retain(|edge| edge.node != id);
            self.nodes[at].before = before;
            let mut kin = std::mem::take(&mut self.nodes[at].kin);
            kin.iter_mut().for_each(|kin| kin.0 = self.real(kin.0));
            self.nodes[at].kin = kin;
        }
    }

    pub(super) fn points(&self, key: usize) -> (Points, SmallVec<[(VkSemaphore, u64); 2]>) {
        let mut points: Points = [0; LANES];
        let mut outside = SmallVec::<[(VkSemaphore, u64); 2]>::new();
        let Some(queue) = self.queues.iter().find(|queue| queue.key == key && !queue.closed) else { return (points, outside) };
        let mut left: Vec<u32> = queue.all.join.iter().chain(&queue.all.fresh).copied().collect();
        while let Some(id) = left.pop() {
            let id = self.real(id);
            let Some(node) = self.node(id).filter(|_| self.live(id)) else { continue };
            match (&node.what, node.sent) {
                (_, Some(sent)) => points[sent.lane] = points[sent.lane].max(sent.value),
                (What::Outside(waits, _), None) => outside.extend(waits.iter().copied()),
                (What::Meet, None) => left.extend(node.before.iter().map(|edge| edge.node)),
                _ => {}
            }
        }
        (points, outside)
    }

    pub(super) fn open(&self) -> Vec<bool> {
        let mut open = vec![false; self.nodes.len()];
        for held in self.memory.values().map(|&at| &self.pieces[at as usize]) {
            let reads = if held.made { &held.reads[..] } else { &[] };
            for access in held.writes.iter().chain(reads) {
                if let Some(at) = self.index(self.real(access.node)) {
                    open[at] = true;
                }
            }
        }
        for access in self.everywhere.wrote.held().iter().chain(if self.everywhere.wrote.held().is_empty() { &[] } else { self.everywhere.reads.held() }) {
            if let Some(at) = self.index(self.real(access.node)) {
                open[at] = true;
            }
        }
        for area in &self.areas.all {
            let reads = if area.made { area.held(Of::Reads) } else { &[] };
            for access in area.held(Of::Wrote).iter().chain(reads) {
                if let Some(at) = self.index(self.real(access.node)) {
                    open[at] = true;
                }
            }
        }
        for pool in self.queues.iter().flat_map(|queue| queue.released.iter().flatten()) {
            for &id in pool.join.iter().chain(&pool.fresh) {
                if let Some(at) = self.index(self.real(id)) {
                    open[at] = true;
                }
            }
        }
        for at in (0..open.len()).rev() {
            if open[at] && matches!(self.nodes[at].what, What::Meet) {
                for edge in &self.nodes[at].before {
                    if let Some(at) = self.index(self.real(edge.node)) {
                        open[at] = true;
                    }
                }
            }
        }
        open
    }

    pub(super) fn ran(&mut self, id: u32, sent: Sent) {
        if let Some(node) = self.node_mut(id) {
            node.sent = Some(sent);
        }
    }

    pub(super) fn settle(&mut self, at: usize, front: SmallVec<[Edge; 4]>) {
        self.nodes[at].before = front;
    }

    pub(super) fn finish(&mut self) -> Vec<Pass> {
        for at in self.window() {
            let node = &mut self.nodes[at];
            if !node.unreal() && !matches!(node.what, What::Outside(..) | What::Whole(_)) {
                node.what = What::Sent;
            }
            node.kin = SmallVec::new();
            if node.sent.is_some() {
                node.before = SmallVec::new();
            }
        }
        self.lists.clear();
        let mut areas = std::mem::take(&mut self.areas);
        areas.tidy(|id| self.live(id));
        self.areas = areas;
        let mut everywhere = std::mem::take(&mut self.everywhere);
        everywhere.tidy(&|id| self.live(id));
        self.everywhere = everywhere;
        self.made.turn(self.base, self.base.wrapping_add(self.nodes.len() as u32));
        if self.memory.len() > 2 * self.tidy + 4096 {
            let (mut memory, mut pieces) = (std::mem::take(&mut self.memory), std::mem::take(&mut self.pieces));
            memory.retain(|_, &mut at| {
                let held = &mut pieces[at as usize];
                held.writes.retain(|access| self.live(access.node));
                held.reads.retain(|access| self.live(access.node));
                let stays = !held.writes.is_empty() || !held.reads.is_empty();
                if !stays {
                    *held = Piece::default();
                    self.free.push(at);
                }
                stays
            });
            self.tidy = memory.len();
            (self.memory, self.pieces) = (memory, pieces);
        }
        std::mem::take(&mut self.joined)
    }

    pub(super) fn forget(&mut self) {
        let (base, signals) = (self.base.wrapping_add(self.nodes.len() as u32), std::mem::take(&mut self.signals));
        *self = Self { base, first: base, signals, ..Self::default() };
    }
}
