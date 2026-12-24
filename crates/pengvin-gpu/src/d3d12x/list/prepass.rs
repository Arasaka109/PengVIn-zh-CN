use std::sync::atomic::{AtomicU64, Ordering};

use super::super::objects::warm;
use super::USER_DATA;

const SLOTS: usize = 1 << 14;
const LAID: u64 = 1;
const LEFT_OUT: u64 = 1 << 1;
const FRAME_AT: u32 = 2;
const FRAME: u64 = 0xffff;
const HELD: u64 = FRAME << FRAME_AT | LAID | LEFT_OUT;
const RECENT: u64 = 3;

const MESH: usize = 11;
const INSTANCE: usize = 14;

static SEEN: [AtomicU64; SLOTS] = [const { AtomicU64::new(0) }; SLOTS];

pub(super) struct Thing<'a> {
    slot: &'a AtomicU64,
    tag: u64,
    frame: u64,
}

impl Thing<'static> {
    pub(super) fn of(user: &[u32; USER_DATA]) -> Option<Self> {
        let (mesh, instance) = (user[MESH], user[INSTANCE]);
        if mesh == 0 || instance == 0 {
            return None;
        }
        let mut hash = u64::from(mesh) << 32 | u64::from(instance);
        hash = (hash ^ hash >> 30).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        hash = (hash ^ hash >> 27).wrapping_mul(0x94d0_49bb_1331_11eb);
        hash ^= hash >> 31;
        Some(Self { slot: &SEEN[hash as usize % SLOTS], tag: hash & !HELD, frame: warm::moment().0 & FRAME })
    }
}

impl Thing<'_> {
    fn held(&self, slot: u64) -> Option<u64> {
        let age = self.frame.wrapping_sub(slot >> FRAME_AT) & FRAME;
        (slot & !HELD == self.tag && age <= RECENT).then_some(slot)
    }

    fn slot(&self, state: u64) -> u64 {
        self.tag | self.frame << FRAME_AT | state
    }

    pub(super) fn lays_depth(&self, colour_waits: bool) -> bool {
        let next = |slot| {
            let state = match self.held(slot) {
                _ if colour_waits => LAID,
                None => 0,
                Some(held) if held >> FRAME_AT & FRAME == self.frame => held & (LAID | LEFT_OUT),
                Some(held) if held & LEFT_OUT != 0 => 0,
                Some(_) => LAID,
            };
            self.slot(state)
        };
        let before = self.slot.update(Ordering::Relaxed, Ordering::Relaxed, next);
        next(before) & LAID != 0
    }

    pub(super) fn leaves_out_colour(&self) -> bool {
        self.slot
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |slot| {
                let laid = self.held(slot).is_some_and(|held| held & LAID != 0);
                (!laid).then(|| self.slot(LEFT_OUT))
            })
            .is_ok()
    }
}
