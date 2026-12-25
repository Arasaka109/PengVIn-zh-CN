use std::sync::{Arc, LazyLock, Mutex, MutexGuard};

use smallvec::SmallVec;

use super::super::backend::{self, VkBackend};
use super::super::list::deferred::DrawCall;
use super::super::pass_time;
use super::super::pipeline::{Binding, CompactCompute};
use super::super::sends::{self, Note};
use super::super::slot_map::FastMap;
use super::super::waves;
use super::fuse::{Launch, Sent};
use super::graph::{Frame, Recorded};
use super::link::Reached;
use super::pass::Body;
use super::schedule::Planned;
use crate::um::to_gpu_va;
use crate::vk::ffi::pass::{VkLaunchAgainPENGVIN, VkPlayAgainPENGVIN};
use crate::vk::ffi::*;
use crate::vk::tape::{self, Mark};

pengvin_core::switch!(READY_LISTS = "dev.gpu.ready_lists", Nvk, Live,
    "Sends a compute list the driver already recorded in an earlier frame, with only its constants written anew.");

const LEAST: usize = 6;
const COPIES: usize = 5;
const MOST: usize = 384;
const OLD: u64 = 240;
const HALF: u32 = 1 << 16;
const BLOCK: u32 = 64;
const BLOCKS: usize = (HALF / BLOCK) as usize - 1;

fn unready<T>(why: Note) -> Option<T> {
    sends::note(why);
    None
}

struct Row {
    table: u32,
    row: u32,
    place: [u64; 3],
    send: [u32; 4],
}

struct Held {
    shader: VkShaderEXT,
    bytes: u32,
    call: DrawCall,
    root: [u32; 64],
    row: Option<Row>,
    _program: Arc<CompactCompute>,
    _bound: Arc<Binding>,
}

pub(super) struct Parts<'a> {
    launches: Vec<Sent<'a>>,
    marks: Vec<Mark>,
    tables: SmallVec<[u64; 4]>,
    sends: Vec<(u32, u32)>,
}

impl<'a> Parts<'a> {
    pub(super) fn of(frame: &'a Frame, given: &'a Recorded, plan: &Planned) -> Option<Self> {
        if !plan.lasts() {
            return unready(Note::UnreadyLoose);
        }
        if plan.turns.len() < LEAST || pass_time::active() {
            return unready(Note::UnreadyShort);
        }
        let mut out = Self { launches: Vec::new(), marks: Vec::new(), tables: SmallVec::new(), sends: Vec::new() };
        for turn in &plan.turns {
            let mut unsent: Option<(u32, u32)> = None;
            for pass in frame.played(given, turn) {
                match &pass.body {
                    Body::Launch(launch) => {
                        if !matches!(launch.call, DrawCall::Dispatch(_) | DrawCall::DispatchIndirect { count: 1, .. }) {
                            return unready(Note::UnreadyCall);
                        }
                        if let Some((at, row)) = launch.row() {
                            let table = out.table(at);
                            if unsent != Some((table, row)) {
                                out.sends.push((table, row));
                            }
                            unsent = Some((table, row + 1));
                        }
                        out.launches.push(Sent::from(&**launch));
                        continue;
                    }
                    Body::Cut(cut) if turn.marks && plan.marks_late => match tape::marks(*cut) {
                        Some(marks) => out.marks.extend(marks),
                        None => return unready(Note::UnreadyCut),
                    },
                    Body::Nothing => {}
                    Body::Crowded(crowded) => crowded.each(|sent| out.launches.push(sent)),
                    _ => return unready(Note::UnreadyCut),
                }
                unsent = None;
            }
        }
        if out.launches.len() < LEAST {
            return unready(Note::UnreadyShort);
        }
        Some(out)
    }

    fn table(&mut self, at: u64) -> u32 {
        let held = self.tables.iter().position(|&table| table == at).unwrap_or_else(|| {
            self.tables.push(at);
            self.tables.len() - 1
        });
        held as u32
    }
}

struct Buffer {
    pool: VkCommandPool,
    cmd: VkCommandBuffer,
    family: u32,
}

struct Slots {
    taken: Vec<bool>,
    laps: Vec<u32>,
}

impl Slots {
    fn take(&mut self, count: u32) -> Option<std::ops::Range<usize>> {
        let count = count.div_ceil(BLOCK).max(1) as usize;
        let mut from = 0;
        while from + count <= BLOCKS {
            match self.taken[from..from + count].iter().rposition(|&taken| taken) {
                Some(taken) => from += taken + 1,
                None => {
                    self.taken[from..from + count].fill(true);
                    return Some(from..from + count);
                }
            }
        }
        None
    }

    fn next(&mut self, blocks: &std::ops::Range<usize>) -> u32 {
        let held = &mut self.laps[blocks.clone()];
        let lap = held.iter().copied().max().unwrap_or(0).wrapping_add(1);
        held.fill(lap);
        lap.wrapping_mul(2 * HALF).wrapping_add(HALF + blocks.start as u32 * BLOCK)
    }
}

struct Ready {
    buffer: Buffer,
    blocks: std::ops::Range<usize>,
    first: u32,
    plan: Arc<Planned>,
    reached: Option<Arc<Reached>>,
    launches: Vec<Held>,
    marks: Vec<Mark>,
    sends: Vec<(u32, u32)>,
    used: u64,
}

struct Store {
    ready: FastMap<usize, SmallVec<[Box<Ready>; COPIES]>>,
    count: usize,
    spare: Vec<Buffer>,
    slots: Slots,
    pruned: u64,
}

static STORE: LazyLock<Mutex<Store>> = LazyLock::new(|| {
    Mutex::new(Store {
        ready: FastMap::default(),
        count: 0,
        spare: Vec::new(),
        slots: Slots { taken: vec![false; BLOCKS], laps: vec![0; BLOCKS] },
        pruned: 0,
    })
});

fn store() -> MutexGuard<'static, Store> {
    STORE.lock().unwrap_or_else(|e| e.into_inner())
}

fn key(plan: &Arc<Planned>) -> usize {
    Arc::as_ptr(plan) as usize
}

impl Store {
    fn retire(&mut self, ready: Ready) -> (Vec<Held>, Option<Arc<Reached>>, Arc<Planned>) {
        self.slots.taken[ready.blocks].fill(false);
        self.spare.push(ready.buffer);
        (ready.launches, ready.reached, ready.plan)
    }

    fn give(&mut self, ready: Box<Ready>, now: u64) -> Vec<(Vec<Held>, Option<Arc<Reached>>, Arc<Planned>)> {
        let mut gone = Vec::new();
        if ready.reached.is_none() || self.count >= MOST {
            gone.push(self.retire(*ready));
        } else {
            let held = self.ready.entry(key(&ready.plan)).or_default();
            held.push(ready);
            self.count += 1;
            if held.len() > COPIES {
                let old = (0..held.len()).min_by_key(|&at| held[at].used).unwrap_or(0);
                let old = held.swap_remove(old);
                self.count -= 1;
                gone.push(self.retire(*old));
            }
        }
        if now.saturating_sub(self.pruned) >= OLD / 4 || self.count >= MOST {
            self.pruned = now;
            let mut old = Vec::new();
            for held in self.ready.values_mut() {
                let mut at = 0;
                while at < held.len() {
                    if now.saturating_sub(held[at].used) < OLD {
                        at += 1;
                    } else {
                        old.push(held.swap_remove(at));
                    }
                }
            }
            self.ready.retain(|_, held| !held.is_empty());
            self.count -= old.len();
            gone.extend(old.into_iter().map(|ready| self.retire(*ready)));
        }
        gone
    }
}

pub(super) struct Lease(Option<Box<Ready>>);

impl Drop for Lease {
    fn drop(&mut self) {
        if let Some(ready) = self.0.take() {
            let gone = store().give(ready, crate::frame::current());
            drop(gone);
        }
    }
}

fn buffer(vk: &VkBackend, family: u32) -> Option<Buffer> {
    let pool = vk.create_family_pool(family)?;
    match vk.allocate_command_buffer(pool, false) {
        Some(cmd) => Some(Buffer { pool, cmd, family }),
        None => {
            vk.destroy_command_pool(pool);
            None
        }
    }
}

fn same_call(a: DrawCall, b: DrawCall) -> bool {
    match (a, b) {
        (DrawCall::Dispatch(a), DrawCall::Dispatch(b)) => a == b,
        (DrawCall::DispatchIndirect { .. }, DrawCall::DispatchIndirect { .. }) => true,
        _ => false,
    }
}

impl Ready {
    fn fits(&self, family: u32, parts: &Parts<'_>, now: &Reached) -> bool {
        self.buffer.family == family
            && self.reached.as_ref().is_some_and(|before| before.covers(now))
            && self.launches.len() == parts.launches.len()
            && self.sends == parts.sends
            && self.marks.len() == parts.marks.len()
            && self.marks.iter().zip(&parts.marks).all(|(a, b)| (a.address, a.size, a.stage) == (b.address, b.size, b.stage))
            && self.launches.iter().zip(&parts.launches).all(|(held, launch)| {
                held.shader == launch.shader
                    && held.bytes == launch.bytes
                    && same_call(held.call, launch.call)
                    && match (&held.row, launch.launch.row()) {
                        (None, None) => true,
                        (Some(held), Some((at, row))) => held.row == row && parts.tables.get(held.table as usize) == Some(&at),
                        _ => false,
                    }
            })
    }

    fn change(&mut self, parts: &Parts<'_>, first: u32) -> bool {
        let Some(play_again) = backend::get().and_then(|vk| vk.fns.play_again) else { return false };
        let mut changes: Vec<VkLaunchAgainPENGVIN> = Vec::new();
        for (at, (held, launch)) in self.launches.iter_mut().zip(&parts.launches).enumerate() {
            waves::dispatched(launch.shader, launch.launch.program.code.program_id());
            let words = (launch.bytes / 4) as usize;
            let groups = match (held.call, launch.call) {
                (DrawCall::DispatchIndirect { va: before, .. }, DrawCall::DispatchIndirect { va, .. }) if va != before => to_gpu_va(va),
                _ => 0,
            };
            held.call = launch.call;
            if let Some(Row { place, send, .. }) = &held.row {
                launch.launch.fill(*place, *send);
            }
            let differs = |at: &usize| held.root[*at] != launch.root[*at];
            let span = (0..words).find(differs).map(|from| from..(from..words).rfind(differs).map_or(from, |last| last) + 1);
            let span = span.unwrap_or(0..0);
            if span.is_empty() && groups == 0 {
                continue;
            }
            held.root[span.clone()].copy_from_slice(&launch.root[span.clone()]);
            changes.push(VkLaunchAgainPENGVIN {
                launch: at as u32,
                first: span.start as u32,
                count: span.len() as u32,
                pad: 0,
                groups,
                pWords: held.root[span].as_ptr(),
            });
        }
        let marks: Vec<u32> = parts.marks.iter().map(|mark| mark.value).collect();
        let sends: Vec<u64> = parts.sends.iter().map(|&(table, row)| to_gpu_va(Launch::sent_by(parts.tables[table as usize], row))).collect();
        let again = VkPlayAgainPENGVIN {
            passes: first.wrapping_sub(self.first),
            launchCount: changes.len() as u32,
            markCount: marks.len() as u32,
            sendCount: sends.len() as u32,
            launchesKept: self.launches.len() as u32,
            pad: 0,
            pLaunches: changes.as_ptr(),
            pMarks: marks.as_ptr(),
            pSends: sends.as_ptr(),
        };
        self.first = first;
        self.marks.clone_from(&parts.marks);
        unsafe { play_again(self.buffer.cmd, &again) == VK_SUCCESS }
    }
}

pub(super) struct Found {
    ready: Box<Ready>,
}

pub(super) fn wanted(vk: &VkBackend) -> bool {
    READY_LISTS.on() && vk.fns.play_again.is_some() && vk.fns.keep_commands.is_some() && vk.descriptors.heap().is_none()
}

pub(super) fn find(family: u32, plan: &Arc<Planned>, parts: &Parts<'_>, reached: &Reached) -> Option<Found> {
    let (mut ready, first) = {
        let mut store = store();
        let Some(held) = store.ready.get_mut(&key(plan)) else { return unready(Note::UnreadyNew) };
        let Some(at) = held.iter().position(|ready| ready.fits(family, parts, reached)) else { return unready(Note::UnreadyFit) };
        let ready = held.swap_remove(at);
        store.count -= 1;
        let first = store.slots.next(&ready.blocks);
        (ready, first)
    };
    ready.used = crate::frame::current();
    if ready.change(parts, first) {
        return Some(Found { ready });
    }
    ready.reached = None;
    drop(Lease(Some(ready)));
    unready(Note::UnreadyBusy)
}

impl Found {
    pub(super) fn first(&self) -> u32 {
        self.ready.first
    }

    pub(super) fn cmd(&self) -> VkCommandBuffer {
        self.ready.buffer.cmd
    }

    pub(super) fn reached(&self, now: Reached) -> Option<Reached> {
        self.ready.reached.as_ref()?.again(now)
    }

    pub(super) fn lend(mut self, reached: &Arc<Reached>) -> Lease {
        self.ready.reached = Some(Arc::clone(reached));
        Lease(Some(self.ready))
    }
}

pub(super) struct Fresh {
    ready: Option<Box<Ready>>,
}

impl Drop for Fresh {
    fn drop(&mut self) {
        drop(Lease(self.ready.take()));
    }
}

pub(super) fn fresh(vk: &VkBackend, family: u32, plan: &Arc<Planned>) -> Option<Fresh> {
    let (spare, blocks, first) = {
        let mut store = store();
        if store.count >= MOST {
            return None;
        }
        let blocks = store.slots.take(plan.nodes)?;
        let first = store.slots.next(&blocks);
        let at = store.spare.iter().position(|held| held.family == family);
        (at.map(|at| store.spare.swap_remove(at)), blocks, first)
    };
    let Some(buffer) = spare.or_else(|| buffer(vk, family)) else {
        store().slots.taken[blocks].fill(false);
        return None;
    };
    let ready = Ready {
        buffer,
        blocks,
        first,
        plan: Arc::clone(plan),
        reached: None,
        launches: Vec::new(),
        marks: Vec::new(),
        sends: Vec::new(),
        used: crate::frame::current(),
    };
    Some(Fresh { ready: Some(Box::new(ready)) })
}

impl Fresh {
    pub(super) fn first(&self) -> u32 {
        self.ready.as_ref().map_or(0, |ready| ready.first)
    }

    pub(super) fn cmd(&self) -> VkCommandBuffer {
        self.ready.as_ref().map_or(0, |ready| ready.buffer.cmd)
    }

    pub(super) fn lend(mut self, parts: Parts<'_>, reached: &Arc<Reached>) -> Lease {
        let mut ready = self.ready.take();
        if let Some(ready) = &mut ready {
            let row = |launch: &Launch| {
                let (at, row) = launch.row()?;
                let table = parts.tables.iter().position(|&table| table == at)? as u32;
                let (place, send) = launch.filled_with()?;
                Some(Row { table, row, place, send })
            };
            ready.launches = parts
                .launches
                .iter()
                .map(|launch| Held {
                    shader: launch.shader,
                    bytes: launch.bytes,
                    call: launch.call,
                    root: *launch.root,
                    row: row(launch.launch),
                    _program: Arc::clone(&launch.launch.program),
                    _bound: Arc::clone(launch.bound),
                })
                .collect();
            ready.marks = parts.marks;
            ready.sends = parts.sends;
            ready.reached = Some(Arc::clone(reached));
        }
        Lease(ready)
    }
}
