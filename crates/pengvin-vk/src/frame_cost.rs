use std::cell::Cell;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

use crate::frame::monotonic_ns;
use crate::vk::VkContext;

const LONGEST_FRAME_NS: u64 = 1_000_000_000;

static WATCHED: AtomicBool = AtomicBool::new(false);
static ROUND: AtomicU64 = AtomicU64::new(0);

static FRAMES: AtomicU64 = AtomicU64::new(0);
static ELAPSED: AtomicU64 = AtomicU64::new(0);
static HELD_AT_PRESENT: AtomicU64 = AtomicU64::new(0);
static HELD_AT_START: AtomicU64 = AtomicU64::new(0);
static RECORDING: AtomicU64 = AtomicU64::new(0);
static SIMULATION: AtomicU64 = AtomicU64::new(0);
static CARD_FRAMES: AtomicU64 = AtomicU64::new(0);
static CARD: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy)]
struct Since {
    round: u64,
    at: u64,
    waited: u64,
}

thread_local! {
    static WAITED: Cell<u64> = const { Cell::new(0) };
    static PRESENTED: Cell<Option<Since>> = const { Cell::new(None) };
    static RECORDED: Cell<Option<Since>> = const { Cell::new(None) };
    static SIMULATED: Cell<Option<Since>> = const { Cell::new(None) };
    static POLLED: Cell<Option<(u64, u64, u64)>> = const { Cell::new(None) };
}

pub(crate) fn watch(ctx: Option<&'static VkContext>) {
    if WATCHED.load(Relaxed) == ctx.is_some() {
        return;
    }
    crate::vk::card_clock::watch(ctx);
    ROUND.fetch_add(1, Relaxed);
    WATCHED.store(ctx.is_some(), Relaxed);
}

fn watched() -> bool {
    WATCHED.load(Relaxed)
}

pub struct Wait(Option<u64>);

impl Drop for Wait {
    fn drop(&mut self) {
        if let Some(began) = self.0 {
            waited(monotonic_ns().saturating_sub(began));
        }
    }
}

pub fn wait() -> Wait {
    Wait(watched().then(monotonic_ns))
}

fn waited(ns: u64) {
    WAITED.set(WAITED.get() + ns);
}

pub fn poll<T>(address: u64, target: u64, look: impl FnOnce() -> T) -> T {
    if !watched() {
        return look();
    }
    let began = match POLLED.get() {
        Some((at, value, looked)) if (at, value) == (address, target) => looked,
        _ => monotonic_ns(),
    };
    let found = look();
    let now = monotonic_ns();
    waited(now.saturating_sub(began));
    POLLED.set(Some((address, target, now)));
    found
}

impl Since {
    fn now(at: u64) -> Self {
        Self { round: ROUND.load(Relaxed), at, waited: WAITED.get() }
    }

    fn until(self, now: Self) -> Option<(u64, u64)> {
        let took = now.at.saturating_sub(self.at);
        (self.round == now.round && took < LONGEST_FRAME_NS).then(|| (took, now.waited - self.waited))
    }
}

pub fn presented() {
    if !watched() {
        return;
    }
    let now = Since::now(monotonic_ns());
    if let Some((took, waited)) = PRESENTED.replace(Some(now)).and_then(|before| before.until(now)) {
        FRAMES.fetch_add(1, Relaxed);
        ELAPSED.fetch_add(took, Relaxed);
        HELD_AT_PRESENT.fetch_add(waited, Relaxed);
    }
}

pub(crate) struct Start(Option<u64>);

impl Drop for Start {
    fn drop(&mut self) {
        if let Some(began) = self.0 {
            HELD_AT_START.fetch_add(monotonic_ns().saturating_sub(began), Relaxed);
        }
    }
}

pub(crate) fn start() -> Start {
    Start(watched().then(monotonic_ns))
}

pub(crate) fn simulation_began() {
    let Some(now) = watched().then(thread_cpu_ns).flatten().map(Since::now) else { return };
    if let Some((took, _)) = SIMULATED.replace(Some(now)).and_then(|before| before.until(now)) {
        SIMULATION.fetch_add(took, Relaxed);
    }
}

pub(crate) fn recording_began() {
    RECORDED.set(watched().then(|| Since::now(monotonic_ns())));
}

pub(crate) fn recording_ended() {
    if let Some((took, waited)) = RECORDED.take().and_then(|began| began.until(Since::now(monotonic_ns()))) {
        RECORDING.fetch_add(took.saturating_sub(waited), Relaxed);
    }
}

pub(crate) fn card_worked(ns: u64) {
    CARD_FRAMES.fetch_add(1, Relaxed);
    CARD.fetch_add(ns, Relaxed);
}

fn thread_cpu_ns() -> Option<u64> {
    let mut t = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    (unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut t) } == 0)
        .then(|| t.tv_sec as u64 * 1_000_000_000 + t.tv_nsec as u64)
}

fn ms_a_frame(ns: u64, frames: u64) -> f32 {
    (ns as f64 * 1e-6 / frames as f64) as f32
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Totals {
    frames: u64,
    elapsed: u64,
    held_at_present: u64,
    held_at_start: u64,
    recording: u64,
    simulation: u64,
    card_frames: u64,
    card: u64,
}

pub(crate) fn totals() -> Totals {
    Totals {
        frames: FRAMES.load(Relaxed),
        elapsed: ELAPSED.load(Relaxed),
        held_at_present: HELD_AT_PRESENT.load(Relaxed),
        held_at_start: HELD_AT_START.load(Relaxed),
        recording: RECORDING.load(Relaxed),
        simulation: SIMULATION.load(Relaxed),
        card_frames: CARD_FRAMES.load(Relaxed),
        card: CARD.load(Relaxed),
    }
}

impl Totals {
    pub(crate) fn cpu_ms_since(self, before: Totals) -> Option<f32> {
        let frames = self.frames - before.frames;
        if frames == 0 {
            return None;
        }
        let elapsed = self.elapsed - before.elapsed;
        let held = (self.held_at_present - before.held_at_present).max(self.held_at_start - before.held_at_start);
        let busy = elapsed
            .saturating_sub(held)
            .max(self.recording - before.recording)
            .max(self.simulation - before.simulation)
            .min(elapsed);
        Some(ms_a_frame(busy, frames))
    }

    pub(crate) fn card_ms_since(self, before: Totals) -> Option<f32> {
        let frames = self.card_frames - before.card_frames;
        (frames != 0).then(|| ms_a_frame(self.card - before.card, frames))
    }
}
