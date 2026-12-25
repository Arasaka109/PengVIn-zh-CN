//! Reflections in water are traced at half size, one ray for every four pixels, and the title only blends the last frames
//! over them. This takes the place of that pass: a pixel gathers the rays around that fit the slope of its own wave.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use super::raw::own;
use super::rr::{Camera, Inputs, Refusal, Role};
use crate::d3d12x::{backend, sync};
use crate::vk::compute::Storage;
use crate::vk::dlssg::{OwnImage, barrier};
use crate::vk::ffi::*;

static ENABLED: AtomicBool = AtomicBool::new(true);

/// Whether water is filtered here instead of by the title's own pass, from the next frame on.
pub fn set(on: bool) {
    ENABLED.store(on, Ordering::Relaxed);
}

pub fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

const WORDS: usize = 33;
type Pass = Storage<10, 0, WORDS, 8>;

struct History {
    size: [u32; 2],
    pictures: [Arc<OwnImage>; 2],
    turn: usize,
    camera: Option<Camera>,
}

static HISTORY: Mutex<Option<History>> = Mutex::new(None);

fn filter(cmd: VkCommandBuffer, global: u32, pass: u32) -> Result<(), Refusal> {
    static PASS: OnceLock<Result<Pass, String>> = OnceLock::new();
    let ctx = backend::get().ok_or("no Vulkan device")?.ctx;
    let run = PASS
        .get_or_init(|| Pass::new(ctx, include_bytes!(concat!(env!("OUT_DIR"), "/water.raw.spv")), "water reflections").map_err(|why| why.to_string()))
        .as_ref()
        .map_err(Clone::clone)?;
    let input = Inputs::read(global, pass, Role::Waves, None)?;
    let size = input.size.map(|side| side * 2);
    let mut held = HISTORY.lock().unwrap_or_else(|e| e.into_inner());
    if held.as_ref().is_none_or(|history| history.size != size) {
        let picture = || own(size, VK_FORMAT_R16G16B16A16_SFLOAT, "water reflections");
        *held = Some(History { size, pictures: [picture()?, picture()?], turn: 0, camera: None });
    }
    let history = held.as_mut().ok_or("no history")?;
    let (frame, lost) = input.frame(history.camera.as_ref()).ok_or("its camera cannot be inverted")?;
    let (adapted, weight) = input.glare.clone().ok_or("no exposure")?;
    let fresh: Vec<_> = history.pictures.iter().filter_map(|picture| picture.to_general()).collect();
    barrier(ctx, cmd, &fresh);
    let [rays, surface, depth, faced, light, distance, ..] = input.images.each_ref().map(|image| image.depth_view.unwrap_or(image.default_view));
    let [before, after] = [history.turn, 1 - history.turn].map(|turn| history.pictures[turn].clone());
    let mut push = [0; WORDS];
    push[..28].copy_from_slice(&frame.geometry().map(f32::to_bits));
    push[28..].copy_from_slice(&[input.exposure as u32, (input.exposure >> 32) as u32, weight as u32, (weight >> 32) as u32, u32::from(lost.is_some())]);
    let views = [rays, distance, light, surface, depth, adapted.default_view, before.view, faced, after.view, input.output];
    unsafe { run.dispatch(cmd, views, [], push, [size[0].div_ceil(8), size[1].div_ceil(8), 1]) };
    barrier(ctx, cmd, &[]);
    sync::hold(cmd, (input.images, input.written, input.glare, before, after));
    history.turn = 1 - history.turn;
    history.camera = Some(input.camera);
    Ok(())
}

/// Whether the light of the water is written. If not, the title's own pass does it.
pub(super) fn record(cmd: VkCommandBuffer, global: u32, pass: u32) -> bool {
    let done = filter(cmd, global, pass);
    if let Err(why) = &done {
        static REFUSED: std::sync::Once = std::sync::Once::new();
        REFUSED.call_once(|| tracing::warn!(%why, "water reflections: the title's own filter stays"));
    }
    done.is_ok()
}
