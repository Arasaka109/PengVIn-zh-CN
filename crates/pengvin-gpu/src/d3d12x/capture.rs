use std::sync::OnceLock;
use std::time::{Duration, Instant};

use crate::d3d12x::backend::{self, VkSemaphore};
use crate::vk::ffi::*;
use crate::vk::compose::Output;
use crate::vk::{Composer, Plane, VkContext, VkError};

const PATIENCE: Duration = Duration::from_secs(20);

/// Takes the width, the height and the pixels read back.
pub(crate) type Done = Box<dyn FnOnce(u32, u32, &[u8]) + Send>;

pub(crate) fn read_region(plane: Plane<'_>, rect: [i32; 4], waits: &[(VkSemaphore, u64)], done: Done) -> bool {
    let Some(vk) = backend::get() else {
        return false;
    };
    if rect[2] <= 0 || rect[3] <= 0 {
        return false;
    }
    let extent = VkExtent2D { width: rect[2] as u32, height: rect[3] as u32 };
    let plane = Plane { source: Some([rect[0], rect[1], rect[0] + rect[2], rect[1] + rect[3]]), placement: None, key: None, ..plane };
    match capture(vk.ctx, &[plane], extent, waits, done) {
        Ok(()) => true,
        Err(why) => {
            tracing::warn!(%why, "splash: the prompts' extent was not read");
            false
        }
    }
}

/// The planes composed as presented, `extent` in size, read back as RGBA8 to `done` on a thread of its own.
pub(crate) fn read_planes(planes: &[Plane<'_>], extent: VkExtent2D, waits: &[(VkSemaphore, u64)], done: Done) -> Result<(), VkError> {
    let vk = backend::get().ok_or_else(|| VkError::Unsupported("no backend".into()))?;
    if planes.is_empty() || extent.width == 0 || extent.height == 0 {
        return Err(VkError::InvalidArgument("nothing to read".into()));
    }
    capture(vk.ctx, planes, extent, waits, done)
}

fn composer(ctx: &'static VkContext) -> Option<&'static Composer> {
    static COMPOSER: OnceLock<Option<Composer>> = OnceLock::new();
    COMPOSER
        .get_or_init(|| match Composer::new(ctx, VK_FORMAT_R8G8B8A8_UNORM, Output::Sdr) {
            Ok(c) => Some(c),
            Err(why) => {
                tracing::warn!(%why, "capture: no composer, nothing is captured");
                None
            }
        })
        .as_ref()
}

fn capture(ctx: &'static VkContext, planes: &[Plane<'_>], extent: VkExtent2D, waits: &[(VkSemaphore, u64)], done: Done) -> Result<(), VkError> {
    let composer = composer(ctx).ok_or_else(|| VkError::InvalidArgument("no composer".into()))?;
    let canvas = crate::vk::compose::Grid::capture(ctx, extent)?;
    let buffer = ctx.create_buffer(
        u64::from(extent.width) * u64::from(extent.height) * 4,
        VK_BUFFER_USAGE_TRANSFER_DST_BIT,
        VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT | VK_MEMORY_PROPERTY_HOST_CACHED_BIT,
        false,
    )?;
    let job = ctx.send_once(ctx.graphics_queue(), waits, &[], |cmd| {
        let layout = VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL;
        let (image, view) = canvas.target();
        composer.record_alone(cmd, planes, (image, view), extent, layout);
        let region = VkBufferImageCopy2::packed(
            0, VkImageSubresourceLayers::single(VK_IMAGE_ASPECT_COLOR_BIT, 0, 0), [extent.width, extent.height, 1],
        );
        unsafe {
            ctx.image_to_buffer(cmd, (image, layout), buffer.buffer, &[region]);
            ctx.order(
                cmd,
                (VK_PIPELINE_STAGE_2_ALL_TRANSFER_BIT, VK_ACCESS_2_TRANSFER_WRITE_BIT),
                (VK_PIPELINE_STAGE_2_HOST_BIT, VK_ACCESS_2_HOST_READ_BIT),
            );
        }
        Ok((canvas, buffer))
    })?;
    let spawned = pengvin_linux::thread::spawn(pengvin_linux::thread::Class::Background, "pengvin capture", 0, move || {
        let start = Instant::now();
        let mut late = false;
        let waited = job.wait_for(100_000_000, || {
            late = start.elapsed() >= PATIENCE;
            crate::d3d12x::lost().is_none().then_some(if late { 1_000_000_000 } else { 100_000_000 })
        });
        match waited {
            Ok((_canvas, buffer)) if !late => {
                let (w, h) = (extent.width, extent.height);
                // SAFETY: the fence passed, so the copy into the mapped buffer of w * h * 4 bytes is done.
                done(w, h, unsafe { std::slice::from_raw_parts(buffer.mapped, w as usize * h as usize * 4) });
            }
            Ok(_) => {}
            Err(why) => tracing::warn!(%why, "capture: fence wait failed"),
        }
    });
    if let Err(e) = spawned {
        tracing::warn!(%e, "capture: no thread to finish it");
    }
    Ok(())
}
