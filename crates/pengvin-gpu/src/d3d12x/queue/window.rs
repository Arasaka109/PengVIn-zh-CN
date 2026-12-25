use smallvec::SmallVec;

use super::{FenceWait, Hold, Line, Op, Order, OrderGuard, Pending, TimelinePoint};
use crate::d3d12x::backend;
use crate::d3d12x::frame::graph::Event;
use crate::d3d12x::frame::send::{self, Given, Window};
use crate::d3d12x::sync::{self, GRAPHICS};
use crate::host_rt::Holds;
use crate::vk::sent::idle;

const MOST: usize = 4096;
const SOON: usize = 384;

pub(super) fn framed(line: &Line, op: &Op) -> bool {
    matches!(op, Op::Execute(_) | Op::Signal { .. })
        && crate::d3d12x::frame::sends()
        && backend::get().is_some_and(|vk| !vk.lane_is_dma(line.lane))
}

struct Gated {
    at: u64,
    points: SmallVec<[TimelinePoint; 2]>,
    within: bool,
}

struct Taken {
    window: Window,
    keys: SmallVec<[(usize, u64); 4]>,
    told: SmallVec<[TimelinePoint; 8]>,
    marks: Vec<sync::Marked>,
    steps: usize,
    lane: usize,
    card_wait: bool,
    story: Option<idle::Story>,
}

impl Taken {
    fn new() -> Self {
        Self {
            window: Window {
                events: Vec::new(),
                given: Vec::new(),
                signals: Vec::new(),
                feed: sync::QueuedFeed { given: Some(0), covered: 0 },
            },
            keys: SmallVec::new(),
            told: SmallVec::new(),
            marks: Vec::new(),
            steps: 0,
            lane: GRAPHICS,
            card_wait: false,
            story: None,
        }
    }

    fn admits(&self, order: &Order, front: &Pending) -> Result<Option<Gated>, Holds> {
        let met = |wait: &FenceWait| {
            super::ready(std::slice::from_ref(wait))
                || self.told.iter().any(|&(sem, value)| sem == wait.sem && value >= wait.value)
        };
        if !front.waits.iter().all(met) {
            return Err(Holds::FENCE);
        }
        if !order.mappings.passed(front.after) || order.held_for_apply(front) {
            return Err(Holds::COPY);
        }
        let Some(Hold::Memory(gate)) = &front.hold else { return Ok(None) };
        match order.gate_in_batch(gate, &self.marks) {
            Some(writers) => Ok(Some(Gated { at: gate.at, points: writers.external, within: writers.in_batch })),
            None if super::published_meets(gate) => Ok(None),
            None => Err(Holds::MEMORY),
        }
    }

    fn take(&mut self, key: usize, lane: usize, (pending, feed): (Pending, sync::QueuedFeed), gated: Option<Gated>) {
        super::released_stand(&pending);
        let Pending { waits, dependencies, hold, op, mark, given, given_ns, blocked, .. } = pending;
        self.story.get_or_insert_with(|| idle::story(given_ns, blocked));
        if !self.keys.iter().any(|&(held, _)| held == key) {
            self.keys.push((key, given));
        }
        let earlier = self.window.feed.given;
        self.window.feed = sync::QueuedFeed {
            given: earlier.zip(feed.given).map(|(earlier, given)| earlier.max(given)),
            covered: feed.covered,
        };
        let events = &mut self.window.events;
        events.extend(waits.into_iter().map(|FenceWait { fence, sem, value }| Event::Fence { key, lane, fence, sem, value }));
        if let Some(Gated { at, points, within }) = gated {
            events.push(Event::Memory { key, lane, at, points, within });
        }
        if let Some(Hold::A8Copy(copy)) = hold {
            events.push(Event::Staged { key, lane, copy });
        }
        match op {
            Op::Execute(cmds) => {
                let op = self.window.given.len() as u32;
                for &cmd in cmds.iter() {
                    let steps = sync::steps(cmd).or_else(|| crate::vk::tape::is_reel(cmd).then(Default::default));
                    self.steps += steps.as_ref().map_or(1, |steps| steps.len());
                    events.push(Event::List { key, lane, op, cmd, steps, strict: dependencies.gpu_wait });
                }
                self.lane = lane;
                self.card_wait |= dependencies.gpu_wait;
                self.marks.extend_from_slice(&dependencies.marks);
                self.window.given.push(Given { cmds, mark, marks: dependencies.marks });
            }
            Op::Signal { fence, sem, value } => {
                self.told.push((sem, value));
                events.push(Event::Signal { key, lane, sem, value });
                self.window.signals.push((fence, sem, value));
            }
            Op::Present(..) | Op::Mappings(..) => unreachable!("only lists and fences are planned"),
        }
    }
}

fn gather(order: &mut Order) -> Option<Taken> {
    let mut taken = Taken::new();
    let mut stuck = SmallVec::<[usize; 8]>::new();
    let mut most = None;
    while !taken.card_wait && taken.steps < *most.get_or_insert_with(|| if send::idle() { SOON } else { MOST }) {
        let next = order
            .lines
            .iter()
            .filter(|(key, line)| !line.busy && !stuck.contains(key))
            .filter_map(|(&key, line)| {
                let front = line.ops.front().filter(|front| framed(line, &front.op))?;
                Some((front.given, key, line.lane))
            })
            .min();
        let Some((_, key, lane)) = next else { break };
        let Some(front) = order.lines.get(&key).and_then(|line| line.ops.front()) else { break };
        if front.dependencies.gpu_wait && !taken.window.events.is_empty() {
            stuck.push(key);
            continue;
        }
        let gated = match taken.admits(order, front) {
            Ok(gated) => gated,
            Err(by) => {
                if by == Holds::MEMORY {
                    super::stand(order, key);
                }
                super::held(order, key, by);
                stuck.push(key);
                continue;
            }
        };
        let frees = matches!(front.op, Op::Signal { .. }) || !front.dependencies.marks.is_empty();
        let Some(popped) = order.pop(key, super::invalidate_feed) else { break };
        taken.take(key, lane, popped, gated);
        if frees {
            stuck.clear();
        }
    }
    (!taken.keys.is_empty()).then_some(taken)
}

fn claim(order: &mut Order, keys: &[(usize, u64)], busy: bool) {
    order.compiling = busy;
    for &(key, given) in keys {
        if let Some(line) = order.lines.get_mut(&key) {
            line.busy = busy;
            line.in_flight_given = busy.then_some(given);
        }
    }
    let vk = backend::get();
    for (lane, held) in order.lane_busy.iter_mut().enumerate() {
        if !vk.is_some_and(|vk| vk.lane_is_dma(lane)) {
            *held = busy;
        }
    }
}

pub(super) fn send(mut order: OrderGuard) -> (OrderGuard, bool) {
    if order.compiling || order.lane_busy.first().copied().unwrap_or(false) {
        return (order, false);
    }
    let Some(Taken { window, keys, lane, card_wait, story, .. }) = gather(&mut order) else {
        return (order, false);
    };
    claim(&mut order, &keys, true);
    if card_wait {
        order.card_wait_sending();
    }
    drop(order);
    let ended = {
        let _story = story.map(idle::telling);
        send::run(window)
    };
    let mut order = super::relocked();
    for (point, marks) in &ended.marks {
        order.sent(*point, marks);
    }
    if card_wait {
        order.gpu_waits_running();
        order.card_wait_sent(ended.last, || sync::last_point(lane));
    }
    claim(&mut order, &keys, false);
    (order, true)
}

pub(super) fn may_hold(order: &Order) -> bool {
    if super::card_waits_running() || order.compiling {
        return false;
    }
    let (mut ready, mut beside) = (false, false);
    for line in order.lines.values().filter(|line| !line.ops.is_empty()) {
        if line.busy || !line.ops.iter().all(|op| framed(line, &op.op)) {
            return false;
        }
        if order.holding(line).is_none() {
            ready = true;
            beside |= line.lane != GRAPHICS;
        }
    }
    ready && send::spare(beside) > super::sender::LOOK_AGAIN.as_nanos() as u64
}
