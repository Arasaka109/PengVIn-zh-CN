//! FidelityFX's FSR 3.1 fallback output and XeSS's are FP16, while the title's after image is RGB9E5. Vulkan lists
//! `E5B9G9R9_UFLOAT_PACK32` without `BLIT_DST` (and without storage or color-attachment support), so the
//! `vkCmdBlitImage2` cannot legally write it. Pack the values in a compute pass into an owned R32_UINT
//! image and copy the packed words into the title's image, whose format supports transfer destinations.

use std::sync::{Arc, OnceLock};

use crate::d3d12x::backend::{self, NativeImageHandle};
use crate::d3d12x::sync;
use crate::vk::NativeImage;
use crate::vk::compute::Storage;
use crate::vk::ffi::*;

const GROUP: u32 = 8;
const SPV: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/e5b9.raw.spv"));

pub(crate) fn record(
    cmd: VkCommandBuffer,
    source: &Arc<NativeImage>,
    packed: &Arc<NativeImage>,
    target: &NativeImageHandle,
) -> Result<(), String> {
    let source_view = source
        .typed_storage_view()
        .map_err(|e| format!("source view: {e}"))?;
    let packed_view = packed
        .typed_storage_view()
        .map_err(|e| format!("packed view: {e}"))?;
    let ctx = backend::get().ok_or("no Vulkan backend")?.ctx;
    static PASS: OnceLock<Result<Storage<2, 0, 0>, String>> = OnceLock::new();
    let pass = PASS.get_or_init(|| {
        Storage::new(ctx, SPV, "upscaler output packed as RGB9E5").map_err(|e| e.to_string())
    }).as_ref().map_err(Clone::clone)?;
    static ONCE: OnceLock<()> = OnceLock::new();
    if ONCE.set(()).is_ok() {
        tracing::info!(
            "upscaling: the title's RGB9E5 output is packed on the card (its format has no blit destination)"
        );
    }
    sync::memory_barrier(cmd);
    let (w, h) = (packed.desc.width, packed.desc.height);
    unsafe { pass.dispatch(cmd, [source_view, packed_view], [], [], [w.div_ceil(GROUP), h.div_ceil(GROUP), 1]) };
    sync::memory_barrier(cmd);
    let layers = VkImageSubresourceLayers::single(VK_IMAGE_ASPECT_COLOR_BIT, 0, 0);
    let region = VkImageCopy2::whole(layers, layers, [w, h, 1]);
    unsafe { ctx.copy_image(cmd, (packed.image, VK_IMAGE_LAYOUT_GENERAL), (target.image, VK_IMAGE_LAYOUT_GENERAL), &[region]) };
    sync::hold(cmd, (source.clone(), packed.clone()));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vk::VkContext;
    use crate::vk::dlssg::{OwnImage, barrier};

    #[test]
    #[ignore = "hardware: a Vulkan GPU"]
    fn packed_texels_keep_their_light_and_a_nan_is_black() {
        const ONE: u16 = 0x3c00;
        const HALF: u16 = 0x3800;
        const QUARTER: u16 = 0x3400;
        const NAN: u16 = 0x7e00;
        const INFINITY: u16 = 0x7c00;
        const MOST: f32 = 65408.0;
        let cases = [
            ("a colour", [ONE, HALF, QUARTER], [1.0, 0.5, 0.25]),
            ("black", [0; 3], [0.0; 3]),
            ("one NaN channel", [NAN, HALF, QUARTER], [0.0, 0.5, 0.25]),
            ("a negative NaN", [HALF, NAN | 0x8000, QUARTER], [0.5, 0.0, 0.25]),
            ("all NaN", [NAN; 3], [0.0; 3]),
            ("infinity", [INFINITY, 0, 0], [MOST, 0.0, 0.0]),
            ("the largest half", [0x7bff, 0, 0], [MOST, 0.0, 0.0]),
            ("a negative", [ONE | 0x8000, HALF, 0], [0.0, 0.5, 0.0]),
            ("rounded up to the next exponent", [0x3bff, 0, 0], [1.0, 0.0, 0.0]),
        ];
        let ctx = VkContext::global().expect("Vulkan");
        let host = VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT;
        let color = VK_IMAGE_ASPECT_COLOR_BIT;
        let size = [cases.len() as u32, 1];
        let texels: Vec<u8> = cases.iter().flat_map(|(_, [r, g, b], _)| [*r, *g, *b, ONE]).flat_map(u16::to_le_bytes).collect();
        let storage = VK_IMAGE_USAGE_STORAGE_BIT;
        let from = OwnImage::new(ctx, size, VK_FORMAT_R16G16B16A16_SFLOAT, storage | VK_IMAGE_USAGE_TRANSFER_DST_BIT, color, "test").unwrap();
        let to = OwnImage::new(ctx, size, VK_FORMAT_R32_UINT, storage | VK_IMAGE_USAGE_TRANSFER_SRC_BIT, color, "test").unwrap();
        let upload = ctx.create_buffer(texels.len() as u64, VK_BUFFER_USAGE_TRANSFER_SRC_BIT, host, false).unwrap();
        // SAFETY: the buffer is mapped and as long as `texels`.
        unsafe { std::ptr::copy_nonoverlapping(texels.as_ptr(), upload.mapped, texels.len()) };
        let packed = ctx.create_buffer(4 * cases.len() as u64, VK_BUFFER_USAGE_TRANSFER_DST_BIT, host, false).unwrap();
        let whole = VkBufferImageCopy2::packed(0, VkImageSubresourceLayers::single(color, 0, 0), [size[0], size[1], 1]);
        let pass = Storage::<2, 0, 0>::new(ctx, SPV, "test").unwrap();
        ctx.submit_one_shot(ctx.compute_queue(), |cmd| {
            barrier(ctx, cmd, &[&from, &to].into_iter().filter_map(OwnImage::to_general).collect::<Vec<_>>());
            unsafe { ctx.buffer_to_image(cmd, upload.buffer, (from.image, VK_IMAGE_LAYOUT_GENERAL), &[whole]) };
            barrier(ctx, cmd, &[]);
            unsafe { pass.dispatch(cmd, [from.view, to.view], [], [], [size[0].div_ceil(GROUP), 1, 1]) };
            barrier(ctx, cmd, &[]);
            unsafe { ctx.image_to_buffer(cmd, (to.image, VK_IMAGE_LAYOUT_GENERAL), packed.buffer, &[whole]) };
            barrier(ctx, cmd, &[]);
            Ok(())
        })
        .unwrap();
        for (i, (name, _, want)) in cases.into_iter().enumerate() {
            // SAFETY: the buffer holds a word per case, written by the submission that is done.
            let word = unsafe { packed.mapped.cast::<u32>().add(i).read_unaligned() };
            let unit = 2f32.powi((word >> 27) as i32 - 24);
            assert_eq!([0, 9, 18].map(|at| ((word >> at) & 511) as f32 * unit), want, "case {name}");
        }
    }
}
