use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicI32, Ordering};

use pengvin_probe::{Mutex, MutexGuard};
use smallvec::{SmallVec, smallvec};

use super::super::backend::{self, VkBackend};
use super::super::fence::{self, FenceRef};
use super::super::list::{self, a8_copy};
use super::super::sends::{self, Note};
use super::super::sync::{self, GRAPHICS, LANES, Points};
use super::super::{command_stats, pass_time, queue, readback};
use super::clock::{self, Clock, Stamps};
use super::cost::{Costs, Flights};
use super::fuse::Seat;
use super::graph::{Event, Frame, Node, Sent, What};
use super::pass::{Body, Kind, Place};
use super::schedule::{self, Lanes, Reason, Sheet, Turn};
use crate::frame::{PresentMark, monotonic_ns};
use crate::vk::ffi::pass::{
    PFN_vkCmdBeginPassPENGVIN, PFN_vkCmdEndPassPENGVIN, Units, VkPassBeginPENGVIN, VkPassEndPENGVIN,
};
use crate::vk::ffi::*;
use crate::vk::tape;

type Point = (VkSemaphore, u64);

const PRE_RASTERIZATION: VkFlags64 = 1 << 38;
const PART: u32 = 64;
const DRAWN: u32 = 12;

pub(in crate::d3d12x) struct Given {
    pub cmds: sync::Batch,
    pub mark: Option<PresentMark>,
    pub marks: Vec<sync::Marked>,
}

pub(in crate::d3d12x) struct Window {
    pub events: Vec<Event>,
    pub given: Vec<Given>,
    pub signals: Vec<(FenceRef, VkSemaphore, u64)>,
    pub feed: sync::QueuedFeed,
}

#[derive(Default)]
pub(in crate::d3d12x) struct Ended {
    pub marks: Vec<(Point, Vec<sync::Marked>)>,
    pub last: Option<Point>,
}

struct Pad {
    family: u32,
    pool: VkCommandPool,
    cmd: VkCommandBuffer,
    lane: usize,
    value: u64,
}

#[derive(Default)]
struct Compiler {
    frame: Frame,
    clock: Clock,
    flights: Flights,
    pads: Vec<Pad>,
    known: [bool; LANES],
}

static COMPILER: LazyLock<Mutex<Compiler>> = LazyLock::new(Mutex::default);

fn compiler() -> MutexGuard<'static, Compiler> {
    COMPILER.lock().unwrap_or_else(|e| e.into_inner())
}

struct Part {
    sheet: usize,
    turns: Range<usize>,
    pad: Pad,
}

enum Piece {
    Part(usize),
    Ready(VkCommandBuffer),
}

#[derive(Default)]
struct Page {
    pieces: Vec<Piece>,
    ends: SmallVec<[(usize, u32); 2]>,
    parts: usize,
}

struct Pages<'a> {
    vk: &'static VkBackend,
    frame: &'a Frame,
    reached: &'a Points,
    pads: &'a mut Vec<Pad>,
    parts: Vec<Part>,
    staged: Vec<a8_copy::Recorded>,
    broken: bool,
}

impl Pages<'_> {
    fn pad(&mut self, lane: usize) -> Option<Pad> {
        let family = self.vk.lane_family(lane);
        let free = self.pads.iter().position(|pad| pad.family == family && self.reached[pad.lane] >= pad.value);
        if let Some(at) = free {
            return Some(Pad { lane, value: 0, ..self.pads.swap_remove(at) });
        }
        let pool = self.vk.create_family_pool(family)?;
        let Some(cmd) = self.vk.allocate_command_buffer(pool, false) else {
            self.vk.destroy_command_pool(pool);
            return None;
        };
        Some(Pad { family, pool, cmd, lane, value: 0 })
    }

    fn part(&mut self, page: &mut Page, sheet: usize, lane: usize, turns: Range<usize>) {
        if turns.is_empty() {
            return;
        }
        let Some(pad) = self.pad(lane) else {
            self.broken = true;
            return;
        };
        page.pieces.push(Piece::Part(self.parts.len()));
        self.parts.push(Part { sheet, turns, pad });
    }

    fn page(&mut self, at: usize, sheet: &Sheet, refused: &[bool]) -> Page {
        let frame = self.frame;
        let mut page = Page::default();
        let mut signals = sheet.signals.iter().peekable();
        let (mut from, mut weight, mut shown) = (0, 0, true);
        for turn in 0..=sheet.turns.len() {
            while let Some(signal) = signals.next_if(|signal| signal.after == turn) {
                self.part(&mut page, at, sheet.lane, from..turn);
                (from, weight) = (turn, 0);
                if !shown && crate::um::shared() && let Some(show) = self.vk.lane_show_cmd(sheet.lane) {
                    page.pieces.push(Piece::Ready(show));
                }
                shown = true;
                page.ends.push((page.pieces.len(), signal.index));
            }
            let Some(held) = sheet.turns.get(turn) else { break };
            let Some(node) = frame.node(held.node) else { continue };
            shown = false;
            if let What::Whole(_) | What::Staged(_) = node.what {
                self.part(&mut page, at, sheet.lane, from..turn);
                (from, weight) = (turn + 1, 0);
                if held.guard.is_some() && let Some(barrier) = self.vk.lane_barrier_cmd(sheet.lane) {
                    page.pieces.push(Piece::Ready(barrier));
                }
                match &node.what {
                    What::Whole(list) if !refused[*list as usize] => page.pieces.push(Piece::Ready(frame.lists[*list as usize].cmd)),
                    What::Staged(copy) => match copy.record(sheet.lane) {
                        Ok(copy) => {
                            page.pieces.push(Piece::Ready(copy.cmd));
                            self.staged.push(copy);
                        }
                        Err(_) => self.broken = true,
                    },
                    _ => {}
                }
                continue;
            }
            let chained = node.kind == Kind::Compute
                && held.waits.iter().any(|wait| sheet.turns[from..turn].iter().rev().take(8).any(|turn| turn.node == wait.pass));
            let most = if chained { 4 * PART } else { PART };
            if weight >= most {
                self.part(&mut page, at, sheet.lane, from..turn);
                (from, weight) = (turn, 0);
            }
            weight += frame.count(node) as u32 * if node.kind == Kind::Draws { DRAWN } else { 1 };
        }
        self.part(&mut page, at, sheet.lane, from..sheet.turns.len());
        page.parts = self.parts.len();
        page
    }
}

fn stages(units: Units, lane: usize) -> VkFlags64 {
    const HELD: [(Units, VkFlags64); 7] = [
        (
            Units::FRONT,
            VK_PIPELINE_STAGE_2_DRAW_INDIRECT_BIT | VK_PIPELINE_STAGE_2_INDEX_INPUT_BIT | VK_PIPELINE_STAGE_2_VERTEX_ATTRIBUTE_INPUT_BIT,
        ),
        (Units::GEOMETRY, PRE_RASTERIZATION),
        (Units::DEPTH, VK_PIPELINE_STAGE_2_EARLY_FRAGMENT_TESTS_BIT | VK_PIPELINE_STAGE_2_LATE_FRAGMENT_TESTS_BIT),
        (Units::PIXEL, VK_PIPELINE_STAGE_2_FRAGMENT_SHADER_BIT),
        (Units::COLOR, VK_PIPELINE_STAGE_2_COLOR_ATTACHMENT_OUTPUT_BIT),
        (Units::COMPUTE, VK_PIPELINE_STAGE_2_COMPUTE_SHADER_BIT),
        (Units::COPY, VK_PIPELINE_STAGE_2_ALL_TRANSFER_BIT),
    ];
    if lane != GRAPHICS || units.meets(Units::BUILD) || units.meets(Units::HOST) {
        return VK_PIPELINE_STAGE_2_ALL_COMMANDS_BIT;
    }
    HELD.into_iter().filter(|(unit, _)| units.meets(*unit)).fold(VK_PIPELINE_STAGE_2_NONE, |all, (_, stage)| all | stage)
}

#[derive(Clone, Copy)]
struct Hand<'a> {
    vk: &'static VkBackend,
    frame: &'a Frame,
    passes: Option<(PFN_vkCmdBeginPassPENGVIN, PFN_vkCmdEndPassPENGVIN)>,
    stamps: Stamps<'a>,
}

impl Hand<'_> {
    fn chained(self, node: &Node, turn: &Turn, rest: &[Turn]) -> u32 {
        if node.units != Units::COMPUTE || !turn.later.meets(Units::COMPUTE) {
            return 0;
        }
        let waits = |later: &&Turn| {
            later.waits.iter().any(|wait| wait.pass == turn.node && !wait.to.meets(Units::FRONT))
                && self.frame.node(later.node).is_some_and(|node| node.units == Units::COMPUTE)
        };
        rest.iter().filter(waits).count() as u32
    }

    fn record(self, lane: usize, turns: &[Turn], pad: &Pad) -> Result<(), VkResult> {
        let Self { vk, frame, passes, stamps } = self;
        let cmd = pad.cmd;
        if !vk.reset_command_pool(pad.pool) {
            return Err(VK_ERROR_OUT_OF_HOST_MEMORY);
        }
        vk.begin_once(cmd)?;
        let mut seat = Seat::default();
        for (at, turn) in turns.iter().enumerate() {
            let Some(node) = frame.node(turn.node) else { continue };
            let timed = stamps.of(turn.node);
            if let Some((pool, began)) = timed {
                clock::stamp(vk, cmd, (pool, began));
            }
            if let Some((from, _, _)) = turn.guard {
                let before = match from.is_empty() {
                    true => (VK_PIPELINE_STAGE_2_NONE, VK_ACCESS_2_NONE),
                    false => (stages(from, lane), VK_ACCESS_2_MEMORY_WRITE_BIT),
                };
                let after = (VK_PIPELINE_STAGE_2_ALL_COMMANDS_BIT, VK_ACCESS_2_MEMORY_READ_BIT | VK_ACCESS_2_MEMORY_WRITE_BIT);
                unsafe { vk.ctx.order(cmd, before, after) };
            }
            if turn.show {
                list::host_barrier(cmd);
            }
            let told = passes.filter(|_| !turn.waits.is_empty() || !turn.later.is_empty());
            if let Some((begin, _)) = told {
                let begins = VkPassBeginPENGVIN {
                    pass: turn.node,
                    units: node.units.0.into(),
                    waitCount: turn.waits.len() as u32,
                    chained: self.chained(node, turn, &turns[at + 1..]),
                    pWaits: turn.waits.as_ptr(),
                };
                unsafe { begin(cmd, &begins) };
            }
            for pass in frame.passes(node) {
                pass_time::planned(cmd, pass.kind, pass.program);
                match &pass.body {
                    Body::Launch(launch) => launch.record(vk, cmd, &mut seat),
                    body => {
                        match body {
                            Body::Cut(cut) => tape::replay(*cut, cmd),
                            Body::Hits(step) => step.record(vk, cmd),
                            Body::Ordered(step) => step.record(vk, cmd),
                            Body::Launch(_) | Body::Nothing => {}
                        }
                        seat = Seat::default();
                    }
                }
            }
            if let Some((_, end)) = told {
                let ends = VkPassEndPENGVIN { pass: turn.node, made: node.made, later: turn.later, queues: turn.queues };
                unsafe { end(cmd, &ends) };
            }
            if let Some((pool, began)) = timed {
                clock::stamp(vk, cmd, (pool, began + 1));
            }
        }
        vk.try_end_command_buffer(cmd)
    }
}

fn lanes(vk: &VkBackend, flights: &Flights, known: &[bool; LANES], now: u64) -> Lanes {
    let passes = vk.fns.cmd_begin_pass.is_some() && vk.fns.cmd_end_pass.is_some();
    let families: [u32; LANES] = std::array::from_fn(|lane| vk.lane_family(lane));
    let apart = queue::card_waits_running();
    let beside = sync::compute_lane(vk)
        .filter(|_| !passes && !apart && !tape::one_queue());
    Lanes {
        beside,
        apart,
        passes,
        families,
        ahead: std::array::from_fn(|lane| flights.ahead(lane, now)),
        guard: known.map(|known| !known),
    }
}

struct Lists {
    ends: Vec<Option<usize>>,
    structures: Vec<Vec<VkCommandBuffer>>,
    marks: Vec<Option<PresentMark>>,
}

fn lists(frame: &Frame, lanes: &Lanes, sheets: &[Sheet], given: &[Given]) -> Lists {
    let count = frame.lists.len();
    let (mut own, mut other) = (vec![None; count], vec![None; count]);
    let mut structures = Vec::with_capacity(sheets.len());
    let mut marks = Vec::with_capacity(sheets.len());
    let latest = given.iter().rev().find_map(|given| given.mark);
    for (at, sheet) in sheets.iter().enumerate() {
        let mut touched = SmallVec::<[usize; 8]>::new();
        let mut mark = None;
        for node in sheet.turns.iter().filter_map(|turn| frame.node(turn.node)) {
            let Some(list) = frame.list_of(node).map(|list| list as usize) else { continue };
            let new = own[list].is_none() && other[list].is_none();
            let end = if lanes.seat(node) == sheet.lane { &mut own[list] } else { &mut other[list] };
            *end = Some(at);
            if (new || matches!(node.what, What::Whole(_)) || node.kind == Kind::Build) && !touched.contains(&list) {
                touched.push(list);
            }
            mark = given.get(frame.lists[list].op as usize).and_then(|given| given.mark).or(mark);
        }
        touched.sort_unstable();
        structures.push(touched.into_iter().map(|list| frame.lists[list].cmd).collect::<Vec<_>>());
        marks.push(mark.or(latest));
    }
    let ends: Vec<Option<usize>> = own.into_iter().zip(other).map(|(own, other)| own.or(other)).collect();
    if let Some(last) = structures.last_mut() {
        last.extend(frame.lists.iter().zip(&ends).filter(|(_, end)| end.is_none()).map(|(list, _)| list.cmd));
    }
    Lists { ends, structures, marks }
}

fn count(given: &[Given], pages: &[Page], marks: &[Option<PresentMark>]) {
    let mut counts = BTreeMap::<PresentMark, (u64, u64)>::new();
    for mark in given.iter().filter(|given| !given.cmds.is_empty()).filter_map(|given| given.mark) {
        counts.entry(mark).or_default().0 += 1;
    }
    for mark in pages.iter().zip(marks).filter(|(page, _)| !page.pieces.is_empty()).filter_map(|(_, mark)| *mark) {
        counts.entry(mark).or_default().1 += 1;
    }
    for (mark, (asked, sent)) in counts {
        if sent > asked {
            crate::frame::split_title_submissions(mark, sent - asked);
        } else {
            crate::frame::coalesce_title_submissions(mark, asked - sent);
            #[cfg(feature = "frame-work")]
            super::super::work::coalesced(mark, asked - sent);
        }
    }
}

fn waits(vk: &VkBackend, reasons: &[Reason], sent: &[Option<Point>]) -> SmallVec<[Point; 4]> {
    let mut waits = SmallVec::<[Point; 4]>::new();
    for reason in reasons {
        let point = match *reason {
            Reason::Sheet(sheet) => sent[sheet],
            Reason::Lane(lane, value) => {
                if sync::last_value(lane) < value
                    && let Err(res) = sync::submit_empty_on(lane)
                {
                    tracing::error!(res, lane, "a queue another one waits for could not be told to say where it is");
                    continue;
                }
                sync::lane_semaphore(lane).map(|sem| (sem, value))
            }
            Reason::Point(sem, value) => Some((sem, value)),
        };
        let Some((sem, value)) = point.filter(|&(sem, value)| vk.semaphore_value(sem) < value) else { continue };
        match waits.iter_mut().find(|(held, _)| *held == sem) {
            Some((_, held)) => *held = (*held).max(value),
            None => waits.push((sem, value)),
        }
    }
    waits
}

fn failed(res: VkResult, lane: usize, what: &'static str) {
    tracing::error!(res, lane, what, "a planned part of the frame could not be sent");
    if res == VK_ERROR_DEVICE_LOST {
        super::super::report_failure("VK_ERROR_DEVICE_LOST in ExecuteCommandLists", true);
    }
}

fn signaled((fence, _, value): &(FenceRef, VkSemaphore, u64), lane: usize, point: Option<Point>) {
    fence.mark_submitted(*value, lane);
    fence::track_submitted_fences(vec![FenceRef::new(fence.this())], point);
}

fn signal_alone(signal: &(FenceRef, VkSemaphore, u64), lane: usize) {
    match sync::submit_tracked_signal(lane, &[], (signal.1, signal.2)) {
        Ok(point) => signaled(signal, lane, point),
        Err(res) => failed(res, lane, "a fence"),
    }
}

pub(in crate::d3d12x) fn run(window: Window) -> Ended {
    let _submitting = crate::um::bind_stats::submitting();
    crate::um::flush_at_queue_point();
    let began = monotonic_ns();
    let Window { events, mut given, signals, mut feed } = window;
    let mut ended = Ended::default();
    let (Some(vk), Some(card)) = (backend::get(), super::card()) else { return ended };
    let mut compiler = compiler();
    let Compiler { frame, clock, flights, pads, known } = &mut *compiler;
    let reached = sync::reached();
    let passed = |sem: VkSemaphore, value: u64| vk.semaphore_value(sem) >= value;
    frame.begin(&reached, &passed);
    clock.read(vk, &reached);
    frame.build(Costs { card, clock }, events, &passed);
    flights.look(began, &reached);
    let lanes = lanes(vk, flights, known, began);
    let cmds: Vec<VkCommandBuffer> = frame.lists.iter().map(|list| list.cmd).collect();
    let copied: Vec<bool> = cmds.iter().map(|&cmd| readback::recorded_on(&[cmd])).collect();
    let sheets = schedule::plan(frame, card, &lanes, |list| copied[list]);
    if sheets.is_empty() {
        frame.finish();
        return ended;
    }
    sends::note(Note::Planned);
    readback::submitting(&cmds);
    let mut refused = vec![false; cmds.len()];
    let mut refused_by = VK_SUCCESS;
    let wholes: Vec<u32> = sheets
        .iter()
        .flat_map(|sheet| &sheet.turns)
        .filter_map(|turn| match frame.node(turn.node)?.what {
            What::Whole(list) => Some(list),
            _ => None,
        })
        .collect();
    for &list in &wholes {
        let cmd = cmds[list as usize];
        if let Err(res) = tape::settle([cmd]) {
            refused[list as usize] = true;
            refused_by = res;
            failed(res, GRAPHICS, "a list recorded for the driver");
        }
        command_stats::order_replays(vk.ctx, &[cmd]);
    }

    let frame_now: &Frame = frame;
    let mut pages = Pages { vk, frame: frame_now, reached: &reached, pads: &mut *pads, parts: Vec::new(), staged: Vec::new(), broken: false };
    let mut book: Vec<Page> = Vec::with_capacity(sheets.len());
    for (at, sheet) in sheets.iter().enumerate() {
        let page = pages.page(at, sheet, &refused);
        book.push(page);
    }
    let Pages { parts, staged, mut broken, .. } = pages;
    let Lists { ends, structures, marks } = lists(frame_now, &lanes, &sheets, &given);
    count(&given, &book, &marks);

    let picked = clock.pick(vk, frame_now, &sheets);
    let stamps = Stamps { pool: clock.pool(), picked: &picked };
    let hand = Hand { vk, frame: frame_now, passes: vk.fns.cmd_begin_pass.zip(vk.fns.cmd_end_pass), stamps };
    let results: Vec<AtomicI32> = parts.iter().map(|_| AtomicI32::new(VK_SUCCESS)).collect();
    let record = |at: usize| {
        let Part { sheet, turns, pad } = &parts[at];
        let sheet = &sheets[*sheet];
        if let Err(res) = hand.record(sheet.lane, &sheet.turns[turns.clone()], pad) {
            results[at].store(res, Ordering::Release);
        }
    };
    let mut sent: Vec<Option<Point>> = vec![None; sheets.len()];
    let mut points: Points = [0; LANES];
    tape::together(parts.len(), &record, |share| {
        if sheets.iter().any(|sheet| !sheet.turns.is_empty())
            && let Err(res) = sync::before_frame(lanes.first(&sheets), marks[0])
        {
            failed(res, sheets[0].lane, "the uploads before it");
            broken = true;
        }
        let clocked = sync::clocked(&cmds);
        let mut late = [true; LANES];
        for (at, (sheet, page)) in sheets.iter().zip(&book).enumerate() {
            share.until(page.parts);
            let mut held = Vec::with_capacity(page.pieces.len());
            let mut places = SmallVec::<[usize; 32]>::new();
            for piece in &page.pieces {
                match *piece {
                    Piece::Ready(cmd) => held.push(cmd),
                    Piece::Part(part) => match results[part].load(Ordering::Acquire) {
                        VK_SUCCESS => held.push(parts[part].pad.cmd),
                        res => {
                            broken = true;
                            failed(res, sheet.lane, "a command buffer of it");
                        }
                    },
                }
                places.push(held.len());
            }
            let told: SmallVec<[[Point; 1]; 2]> =
                page.ends.iter().map(|&(_, index)| [(signals[index as usize].1, signals[index as usize].2)]).collect();
            let mut segments: SmallVec<[sync::SignalSegment<'_>; 4]> = page
                .ends
                .iter()
                .zip(&told)
                .map(|(&(end, _), told)| sync::SignalSegment { cmd_end: end.checked_sub(1).map_or(0, |end| places[end]), signals: told })
                .collect();
            if segments.last().is_none_or(|last| last.cmd_end < held.len()) {
                segments.push(sync::SignalSegment { cmd_end: held.len(), signals: &[] });
            }
            let mut waits = waits(vk, &sheet.reasons, &sent);
            if std::mem::take(&mut late[sheet.lane]) {
                waits.extend(clocked.waits(sheet.lane));
            }
            match sync::submit_sheet(sheet.lane, &held, &segments, &waits, &structures[at], feed, marks[at]) {
                Ok(point) => {
                    let now = monotonic_ns();
                    if at == 0 {
                        flights.prepared(now.saturating_sub(began));
                    }
                    flights.sent(sheet.lane, point.1, sheet.ns, now);
                    sent[at] = Some(point);
                    points[sheet.lane] = points[sheet.lane].max(point.1);
                    feed = feed.after_one();
                    let over: Vec<VkCommandBuffer> =
                        cmds.iter().zip(&ends).filter(|(_, end)| **end == Some(at)).map(|(&cmd, _)| cmd).collect();
                    sync::told(&over, point);
                    for &(_, index) in &page.ends {
                        signaled(&signals[index as usize], sheet.lane, Some(point));
                    }
                }
                Err(res) => {
                    broken = true;
                    refused_by = res;
                    failed(res, sheet.lane, "a submission");
                    page.ends.iter().for_each(|&(_, index)| signal_alone(&signals[index as usize], sheet.lane));
                }
            }
        }
        clocked.over(&points);
    });

    for Part { sheet, pad, .. } in parts {
        let value = sent[sheet].map_or(0, |(_, value)| value);
        pads.push(Pad { value, ..pad });
    }
    let mut beside = 0;
    for (sheet, point) in sheets.iter().zip(&sent) {
        let Some((_, value)) = *point else { continue };
        known[sheet.lane] = true;
        for turn in &sheet.turns {
            if let Some(&(node, pair)) = picked.iter().find(|(node, _)| *node == turn.node) {
                clock.sent(frame, node, pair, sheet.lane, value);
            }
            beside += u64::from(sheet.lane != GRAPHICS);
            frame.ran(turn.node, Sent { lane: sheet.lane, value, told: turn.later, queues: turn.queues });
        }
        for signal in &sheet.signals {
            frame.ran(signal.node, Sent { lane: sheet.lane, value, told: Units::NONE, queues: 0 });
        }
    }
    let lost = sheets.iter().zip(&sent).filter(|(_, point)| point.is_none()).flat_map(|(sheet, _)| &sheet.turns);
    for &(_, pair) in lost.filter_map(|turn| picked.iter().find(|(node, _)| *node == turn.node)) {
        clock.give(vk, pair);
    }
    let turns = || sheets.iter().flat_map(|sheet| &sheet.turns);
    sends::count(Note::Passes, turns().count() as u64);
    sends::count(Note::Beside, beside);
    sends::count(Note::Waits, turns().map(|turn| turn.waits.len() as u64).sum());
    sends::count(Note::Guards, turns().filter(|turn| turn.guard.is_some()).count() as u64);
    sends::count(Note::Crossing, sheets.iter().map(|sheet| sheet.reasons.len() as u64).sum());
    for (op, given) in given.iter_mut().enumerate() {
        let mut marks = std::mem::take(&mut given.marks);
        if marks.is_empty() {
            continue;
        }
        let of = frame.lists.iter().zip(&ends).filter(|(list, _)| list.op as usize == op).filter_map(|(_, end)| *end).max();
        let lost = frame.lists.iter().zip(&refused).any(|(list, &refused)| refused && list.op as usize == op);
        if lost || of.is_some_and(|sheet| sent[sheet].is_none()) {
            let lane = of.map_or(GRAPHICS, |sheet| sheets[sheet].lane);
            marks.iter_mut().for_each(|mark| mark.released_in = None);
            if let Some(point) = queue::refused(lane, refused_by, &marks) {
                ended.marks.push((point, marks));
            }
            continue;
        }
        if let Some(point) = of.and_then(|sheet| sent[sheet]).or_else(|| sent.iter().rev().find_map(|point| *point)) {
            ended.marks.push((point, marks));
        }
    }
    ended.last = sent.iter().rev().find_map(|point| *point);
    given.iter_mut().for_each(|given| given.cmds.sent_through(points));
    let joined = frame.finish();
    if !joined.is_empty() || !staged.is_empty() {
        sync::retire_points(points, (joined, staged));
    }
    if broken {
        frame.forget();
        *known = [false; LANES];
    }
    drop(compiler);
    drop(given);
    ended
}

pub(in crate::d3d12x) fn spare(beside: bool) -> u64 {
    let Ok(mut compiler) = COMPILER.try_lock() else { return 0 };
    let now = monotonic_ns();
    let lanes: SmallVec<[usize; 2]> = match beside.then(|| backend::get().and_then(|vk| sync::compute_lane(vk))).flatten() {
        Some(lane) if !tape::one_queue() => smallvec![GRAPHICS, lane],
        _ => smallvec![GRAPHICS],
    };
    compiler.flights.spare(now, &sync::reached(), &lanes)
}

pub(in crate::d3d12x) fn idle() -> bool {
    let Ok(mut compiler) = COMPILER.try_lock() else { return false };
    let now = monotonic_ns();
    compiler.flights.look(now, &sync::reached());
    compiler.flights.ahead(GRAPHICS, now) == 0
}

pub(in crate::d3d12x) fn before_present(key: usize) -> SmallVec<[Point; 4]> {
    let compiler = compiler();
    let (points, mut waits) = compiler.frame.points(key);
    for (lane, &value) in points.iter().enumerate().filter(|&(lane, &value)| lane != GRAPHICS && value != 0) {
        waits.extend(sync::lane_semaphore(lane).map(|sem| (sem, value)));
    }
    waits.retain(|&mut (sem, value)| backend::get().is_some_and(|vk| vk.semaphore_value(sem) < value));
    waits.into_iter().collect()
}

pub(in crate::d3d12x) fn presented(key: usize, home: usize, memory: Option<Vec<(u64, u64)>>) {
    if let Some(sem) = sync::lane_semaphore(GRAPHICS) {
        let point = (sem, sync::last_value(GRAPHICS) + 1);
        compiler().frame.shown(key, home, GRAPHICS, point, memory);
    }
}

pub(in crate::d3d12x) fn close(key: usize) {
    compiler().frame.close(key);
}

pub(in crate::d3d12x) fn named(pass: u32) -> Option<(Kind, Option<u64>, Place)> {
    let compiler = COMPILER.try_lock().ok()?;
    let node = compiler.frame.node(pass)?;
    Some((node.kind, node.program, node.place))
}
