use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, OnceLock};

use pengvin_core::gpu::nvidia::Pass as Family;
use pengvin_shader::gfx10::loads::{At, Load, Recipe, Touch, Touches, What, touches};
use pengvin_shader::native::HwStage;

use super::crumbs::{self, Shaders};
use super::frame::memory::{Told, Uses, made_lately};
use crate::vk::ffi::pass::Units;

const SLOT: u32 = 32;
const WIDEST_TABLE: u32 = 64 << 10;
const OWN: std::ops::Range<u64> = SPILL..VERTEX + 0x1000;
pub(super) const SPILL: u64 = 0x1000;
pub(super) const VERTEX: u64 = 0x2000;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Wants {
    Constants,
    Read,
    Written,
}

#[derive(Clone, Copy)]
struct Kept {
    slot: u32,
    kind: Wants,
}

struct Table {
    user: u8,
    slots: Box<[u32]>,
    kinds: Box<[Wants]>,
}

#[derive(Default)]
pub(super) struct Stage {
    tables: Box<[Table]>,
    written: Box<[Table]>,
    indexed: Box<[(Load, bool)]>,
    pointers: Box<[(u8, u32, u32)]>,
    far: Box<[Touch]>,
    recipe: Recipe,
    rays: bool,
    constants: bool,
    unnamed_constants: bool,
    unnamed_reads: bool,
    unnamed_writes: bool,
    pub writes: bool,
    pub words: u64,
    pub code: u32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Side {
    Compute,
    Low,
    Pixel,
    Other,
}

pub(super) struct Part {
    pub side: Side,
    pub first: u8,
    pub stage: Arc<Stage>,
}

pub(super) struct Reach {
    pub family: Family,
    pub parts: Box<[Part]>,
}

#[derive(Default)]
pub(super) struct Cell {
    asked: AtomicBool,
    found: OnceLock<Arc<Reach>>,
}

impl Cell {
    pub(super) fn get(self: &Arc<Self>, shaders: impl FnOnce() -> Shaders) -> Option<&Arc<Reach>> {
        if let Some(found) = self.found.get() {
            return Some(found);
        }
        if !self.asked.load(Relaxed) && !self.asked.swap(true, Relaxed) {
            let (cell, shaders) = (Arc::clone(self), shaders());
            super::compiler::scan_tables(move || {
                let _ = cell.found.set(Arc::new(Reach::of(&shaders)));
            });
        }
        None
    }
}

impl Reach {
    fn of(shaders: &Shaders) -> Self {
        let family = |program: u32, draw: bool| {
            pengvin_core::gpu::nvidia::pass(super::pass_time::pass_of(program, draw, None))
        };
        match shaders {
            Shaders::Compute(program) => Self {
                family: family(program.code.program_id(), false),
                parts: Box::new([Part { side: Side::Compute, first: 0, stage: Arc::clone(program.code.stage(program.wave64)) }]),
            },
            Shaders::Graphics(stages) => {
                let named = stages.iter().find(|(stage, ..)| *stage == HwStage::Ps).or(stages.first());
                Self {
                    family: named.map_or(Family::Other, |(_, code, _)| family(code.program_id(), true)),
                    parts: stages
                        .iter()
                        .map(|(stage, code, opts)| {
                            let (side, first) = match stage {
                                HwStage::Ps => (Side::Pixel, 0),
                                HwStage::Ms | HwStage::Gs => (Side::Low, if opts.ngg_es_verts != 0 { 8 } else { 0 }),
                                HwStage::Vs => (Side::Low, 0),
                                _ => (Side::Other, 0),
                            };
                            Part { side, first, stage: Arc::clone(code.stage(opts.wave64)) }
                        })
                        .collect(),
                }
            }
        }
    }
}

fn tables(kept: &[(u8, Kept)]) -> Box<[Table]> {
    kept.chunk_by(|a, b| a.0 == b.0)
        .map(|of| Table {
            user: of[0].0,
            slots: of.iter().map(|(_, kept)| kept.slot).collect(),
            kinds: of.iter().map(|(_, kept)| kept.kind).collect(),
        })
        .collect()
}

impl Stage {
    pub(super) fn of(code: &[u8], wave64: bool) -> Self {
        let Touches { found, recipe } = touches(code, wave64);
        let mut stage = Self { words: recipe.users(), code: code.len() as u32, recipe, ..Self::default() };
        let mut slots: Vec<(u8, Kept)> = Vec::new();
        let mut indexed: Vec<(Load, bool)> = Vec::new();
        let mut pointers = Vec::new();
        let mut far = Vec::new();
        for touch in found {
            let Touch { at, what, write } = touch;
            stage.writes |= write;
            if what == What::Rays {
                stage.rays = true;
                continue;
            }
            match at {
                At::Slot(load) => {
                    let slot = load.offset & !(SLOT - 1);
                    stage.words |= 1 << load.base.min(63);
                    if let Some(bits) = load.index {
                        stage.words |= 1 << bits.user.min(63);
                        let load = Load { offset: slot, ..load };
                        match indexed.iter_mut().find(|(held, _)| *held == load) {
                            Some((_, held)) => *held |= write,
                            None => indexed.push((load, write)),
                        }
                    } else {
                        let kind = match what {
                            _ if write => Wants::Written,
                            What::Constants => Wants::Constants,
                            _ => Wants::Read,
                        };
                        stage.constants |= kind == Wants::Constants;
                        slots.push((load.base, Kept { slot, kind }));
                    }
                }
                At::Pointer { user, from, bytes } => {
                    stage.words |= 3 << user.min(62);
                    stage.constants = true;
                    pointers.push((user, from, bytes));
                }
                At::Unknown => match what {
                    _ if write => stage.unnamed_writes = true,
                    What::Constants => stage.unnamed_constants = true,
                    _ => stage.unnamed_reads = true,
                },
                At::Far(_) | At::Words(_) | At::Memory { .. } => far.push(touch),
            }
        }
        slots.sort_unstable_by_key(|(user, kept)| (*user, kept.slot));
        slots.dedup_by(|next, held| {
            let same = (next.0, next.1.slot) == (held.0, held.1.slot);
            if same {
                held.1.kind = held.1.kind.max(next.1.kind);
            }
            same
        });
        stage.tables = tables(&slots);
        slots.retain(|(_, kept)| kept.kind == Wants::Written);
        stage.written = tables(&slots);
        (stage.indexed, stage.pointers, stage.far) = (indexed.into(), pointers.into(), far.into());
        stage
    }

    pub(super) fn rays(&self) -> bool {
        self.rays
    }

    pub(super) fn named(&self) -> impl Iterator<Item = (u8, u32, bool)> + '_ {
        self.tables.iter().flat_map(|table| {
            table.slots.iter().zip(&table.kinds).map(move |(&slot, &kind)| (table.user, slot, kind == Wants::Constants))
        })
    }

    pub(super) fn pointers(&self) -> &[(u8, u32, u32)] {
        &self.pointers
    }

    pub(super) fn hides(&self) -> bool {
        !self.far.is_empty()
    }

    pub(super) fn gather(&self, given: &Given<'_>, units: Units, mut follow: Option<&mut Followed>, uses: &mut Uses) {
        thread_local! {
            static ROWS: RefCell<(Vec<u8>, Vec<Option<u32>>)> = const { RefCell::new((Vec::new(), Vec::new())) };
        }
        let compute = follow.is_some();
        let blind = self.unnamed_reads && !compute;
        let user = |at: u8| at.checked_sub(given.first).filter(|&at| at < given.count).and_then(|at| given.user.get(usize::from(at)).copied());
        let name = |uses: &mut Uses, at: u64, row: [u8; 32], write: bool| {
            if compute { uses.slot(at, row, units, write) } else { uses.row(row, units, write) }
        };
        let lost = |uses: &mut Uses, what: What, write: bool| {
            if what == What::Constants && !write { uses.constants(units) } else { uses.unnamed(units, write) }
        };
        if self.rays {
            uses.structures(units, false);
        }
        if self.unnamed_reads {
            uses.unnamed(units, false);
        }
        if self.unnamed_writes {
            uses.unnamed(units, true);
        }
        if self.unnamed_constants || blind && self.constants {
            uses.constants(units);
        }
        let tables = if blind { &self.written } else { &self.tables };
        ROWS.with_borrow_mut(|(rows, values)| {
            for table in tables {
                let (Some(&first), Some(&last)) = (table.slots.first(), table.slots.last()) else { continue };
                let base = user(table.user).map(|base| u64::from(base & !3));
                if base == Some(0) {
                    continue;
                }
                let len = last - first + SLOT;
                rows.resize(rows.len().max(len as usize), 0);
                let base = base.filter(|base| {
                    len <= WIDEST_TABLE && crumbs::peek_slots(base + u64::from(first), &table.slots, &mut rows[..len as usize])
                });
                for (&slot, &kind) in table.slots.iter().zip(&table.kinds) {
                    let write = kind == Wants::Written;
                    let found = base.and_then(|base| {
                        let row = rows[(slot - first) as usize..][..SLOT as usize].try_into().unwrap();
                        name(uses, base + u64::from(slot), row, write)
                    });
                    if found.is_none() {
                        lost(uses, if kind == Wants::Constants { What::Constants } else { What::Buffer }, write);
                    }
                }
            }
            for &(load, write) in &self.indexed {
                if blind && !write {
                    continue;
                }
                let found = load.at(user).map(|at| at & !3).and_then(|at| name(uses, at, row_at(at)?, write));
                if found.is_none() {
                    uses.unnamed(units, write);
                }
            }
            if !blind {
                for &(at, from, bytes) in &self.pointers {
                    let words = at.checked_add(1).and_then(|high| Some((user(at)?, user(high)?)));
                    match words.map(|(low, high)| u64::from(low & !3) | u64::from(high & 0xffff) << 32) {
                        Some(0) => {}
                        Some(va) if OWN.contains(&va) => {}
                        Some(va) => uses.add(va + u64::from(from), u64::from(bytes), units, false),
                        None => uses.constants(units),
                    }
                }
            }
            if self.far.is_empty() {
                return;
            }
            self.recipe.run(user, |at| given.own(at).or_else(|| follow.as_deref_mut()?.read(at)), values);
            for &Touch { at, what, write } in &self.far {
                let hidden = blind && !write;
                let found = match at {
                    At::Far(at) => match at.at(values) {
                        Some(at) if OWN.contains(&at) => given.own_row(at).and_then(|row| uses.row(row, units, write)),
                        _ if hidden => continue,
                        Some(at) => row_at(at).and_then(|row| name(uses, at, row, write)),
                        None => None,
                    },
                    _ if hidden => continue,
                    At::Words(words) => words
                        .iter()
                        .map(|&at| values.get(usize::from(at)).copied().flatten())
                        .collect::<Option<smallvec::SmallVec<[u32; 4]>>>()
                        .and_then(|words| uses.row(padded(&words), units, write)),
                    At::Memory { at, bytes } => at.at(values).map(|at| {
                        if !OWN.contains(&at) {
                            uses.add(at, u64::from(bytes), units, false);
                        }
                    }),
                    _ => None,
                };
                if found.is_none() {
                    lost(uses, what, write);
                }
            }
        });
    }
}

fn row_at(at: u64) -> Option<[u8; 32]> {
    let mut row = [0; 32];
    crumbs::peek(at, &mut row).then_some(row)
}

fn padded(words: &[u32]) -> [u8; 32] {
    let mut row = [0; 32];
    for (to, word) in row.as_chunks_mut::<4>().0.iter_mut().zip(words) {
        *to = word.to_le_bytes();
    }
    row
}

pub(super) struct Given<'a> {
    pub user: [u32; 32],
    pub first: u8,
    pub count: u8,
    pub spill: &'a [u32],
    pub heaps: &'a [u32],
    pub vertex: &'a [[u32; 4]],
}

impl Given<'_> {
    fn own(&self, at: u64) -> Option<u32> {
        if at >= VERTEX {
            let word = at.checked_sub(VERTEX)? as usize / 4;
            return self.vertex.get(word / 4).map(|words| words[word & 3]);
        }
        let word = at.checked_sub(SPILL)? as usize / 4;
        self.spill.get(word).or_else(|| self.heaps.get(word - self.spill.len())).copied()
    }

    fn own_row(&self, at: u64) -> Option<[u8; 32]> {
        let words: smallvec::SmallVec<[u32; 4]> = (0..4).map(|k| self.own(at + 4 * k)).collect::<Option<_>>()?;
        Some(padded(&words))
    }
}

const FOLLOWED: usize = 64;
const SLOW_TICKS: u64 = 1200;
static ASKED: AtomicU64 = AtomicU64::new(0);
static TICKS: AtomicU64 = AtomicU64::new(0);
static STOPPED: AtomicBool = AtomicBool::new(false);

pub(super) struct Followed {
    kept: Box<[(u64, u32); FOLLOWED]>,
    told: Told,
    ticket: u32,
}

impl Default for Followed {
    fn default() -> Self {
        Self { kept: Box::new([(0, 0); FOLLOWED]), told: Told::default(), ticket: 0 }
    }
}

impl Followed {
    pub(super) fn take(&mut self) -> Told {
        self.kept.fill((0, 0));
        self.ticket = 0;
        std::mem::take(&mut self.told)
    }

    pub(super) fn open(&mut self) -> u32 {
        self.ticket += 1;
        self.ticket
    }

    fn read(&mut self, at: u64) -> Option<u32> {
        let kept = &mut self.kept[(at >> 2).wrapping_mul(0x9e37_79b9_7f4a_7c15).wrapping_shr(58) as usize % FOLLOWED];
        if kept.0 == at {
            self.told.by.push((kept.1, self.ticket));
            return Some(self.told.words[kept.1 as usize].1);
        }
        if STOPPED.load(Relaxed) || made_lately(at) {
            return None;
        }
        let began = unsafe { std::arch::x86_64::_rdtsc() };
        let mut word = [0; 4];
        let read = crumbs::peek(at, &mut word);
        let took = unsafe { std::arch::x86_64::_rdtsc() }.wrapping_sub(began);
        let (asked, ticks) = (ASKED.fetch_add(1, Relaxed) + 1, TICKS.fetch_add(took.min(1 << 16), Relaxed) + took.min(1 << 16));
        if asked == 4096 {
            if ticks / asked > SLOW_TICKS && !STOPPED.swap(true, Relaxed) {
                tracing::info!(ticks = ticks / asked, "the title's constants are slow to read from here: what they name is left to its barriers");
            }
            ASKED.store(0, Relaxed);
            TICKS.store(0, Relaxed);
        }
        if !read {
            return None;
        }
        let value = u32::from_le_bytes(word);
        *kept = (at, self.told.words.len() as u32);
        self.told.words.push((at, value));
        self.told.by.push((kept.1, self.ticket));
        Some(value)
    }
}
