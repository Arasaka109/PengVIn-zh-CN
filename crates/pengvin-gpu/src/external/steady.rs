use std::sync::{Arc, OnceLock};

use pengvin_probe::Mutex;

use super::{DXGI_R16G16B16A16_FLOAT, fresh_image};
use crate::d3d12x::{backend, sync};
use crate::vk::NativeImage;
use crate::vk::compute::Storage;
use crate::vk::ffi::*;

const GROUP: u32 = 8;
const SPV: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/steady.raw.spv"));

type Pass = Storage<3, 0, 0, 2>;

pengvin_core::switch!(
    STEADY_LIGHTS = "dev.gpu.steady_lights", Always, Live,
    "Upscalers get a light smaller than a pixel held down as the title's own TAAU does, so distant lights stay steady."
);

pub(super) struct Lights {
    color: Arc<NativeImage>,
    exposure: Arc<NativeImage>,
    pub(super) steadied: Arc<NativeImage>,
    target: VkImageView,
}

impl Lights {
    pub(super) fn of(color: &Arc<NativeImage>, exposure: Option<&Arc<NativeImage>>) -> Option<Self> {
        let exposure = exposure.filter(|_| STEADY_LIGHTS.on())?;
        let sampled = |image: &NativeImage| {
            image.default_view != 0 && image.desc.samples <= 1 && image.effective_usage & VK_IMAGE_USAGE_SAMPLED_BIT != 0
        };
        if !sampled(color) || !sampled(exposure) {
            return None;
        }
        let steadied = image(color.desc.width, color.desc.height)?;
        let target = steadied.typed_storage_view().ok()?;
        Some(Self { color: Arc::clone(color), exposure: Arc::clone(exposure), steadied, target })
    }

    pub(super) fn record(&self, cmd: VkCommandBuffer) -> Result<(), String> {
        let ctx = backend::get().ok_or("no Vulkan backend")?.ctx;
        static PASS: OnceLock<Result<Pass, String>> = OnceLock::new();
        let pass = PASS
            .get_or_init(|| Storage::new(ctx, SPV, "steady distant lights").map_err(|why| why.to_string()))
            .as_ref()
            .map_err(Clone::clone)?;
        let d = &self.steadied.desc;
        let groups = [d.width.div_ceil(GROUP), d.height.div_ceil(GROUP), 1];
        sync::memory_barrier(cmd);
        unsafe { pass.dispatch(cmd, [self.color.default_view, self.exposure.default_view, self.target], [], [], groups) };
        sync::memory_barrier(cmd);
        sync::hold(cmd, (Arc::clone(&self.color), Arc::clone(&self.exposure), Arc::clone(&self.steadied)));
        Ok(())
    }
}

fn image(width: u32, height: u32) -> Option<Arc<NativeImage>> {
    static STEADIED: Mutex<Option<Arc<NativeImage>>> = Mutex::new(None);
    let mut steadied = STEADIED.lock().unwrap_or_else(|e| e.into_inner());
    if steadied.as_ref().is_none_or(|image| [image.desc.width, image.desc.height] != [width, height]) {
        *steadied = Some(fresh_image(width, height, DXGI_R16G16B16A16_FLOAT, "the upscaler's colour with steady lights")?);
    }
    steadied.clone()
}
