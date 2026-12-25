use std::sync::atomic::{AtomicBool, Ordering::{Acquire, Relaxed, Release}};

mod areas;
mod clock;
mod closure;
mod cost;
pub(in crate::d3d12x) mod fuse;
pub(in crate::d3d12x) mod graph;
pub(in crate::d3d12x) mod hits;
pub(in crate::d3d12x) mod memory;
pub(in crate::d3d12x) mod order;
pub(in crate::d3d12x) mod pass;
mod schedule;
pub(in crate::d3d12x) mod send;

pengvin_core::switch!(pub(in crate::d3d12x) FRAME_COMPILER = "dev.gpu.frame_compiler", Never, Live, "Plans the whole frame before the card gets it: what runs together, what is joined and what waits for what.");

static BEGUN: AtomicBool = AtomicBool::new(false);

pub(in crate::d3d12x) fn card() -> Option<&'static pengvin_core::gpu::nvidia::Plan> {
    pengvin_core::gpu::nvidia::plan()
}

pub(in crate::d3d12x) fn on() -> bool {
    let on = FRAME_COMPILER.on() && card().is_some();
    if on && !BEGUN.load(Relaxed) {
        BEGUN.store(true, Release);
    }
    on
}

pub(in crate::d3d12x) fn sends() -> bool {
    BEGUN.load(Acquire) || on()
}
