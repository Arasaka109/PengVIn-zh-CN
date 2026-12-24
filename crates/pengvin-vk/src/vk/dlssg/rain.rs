//! Frame generation's depth and motion vectors without the raindrops the title draws into them (`rain.comp`).
use super::*;
use crate::vk::compute::Storage;
use std::ptr::null;

const WORDS: usize = 24;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Params {
    to_previous: M4,
    up: [f32; 4],
    scale: [f32; 2],
    size: [u32; 2],
}
const _: () = assert!(size_of::<Params>() == WORDS * 4);

impl Params {
    /// `None` when the frames do not say how a still point moved between them: the inputs are then copied.
    fn new(now: &Prepare, before: Option<&Prepare>, allocated: [u32; 2]) -> Option<Self> {
        let before = before.filter(|_| !now.reset)?;
        let (camera, previous) = (now.camera?, before.camera?);
        if (0..2).any(|i| now.render[i] == 0 || now.render[i] > allocated[i] || !now.motion_scale[i].is_finite()) {
            return None;
        }
        let aspect = now.render[0] as f32 / now.render[1] as f32;
        let to_previous = camera_matrices(now, Some(before), aspect).clip_to_prev_clip;
        let world_to_clip = mul(&invert(&view_to_world(&previous, camera[0]))?, &projection(before, aspect)?);
        let params = Self { to_previous, up: world_to_clip[2], scale: now.motion_scale, size: now.render };
        (to_previous != IDENTITY || camera == previous).then_some(params)
    }

    fn words(self) -> [u32; WORDS] {
        // SAFETY: both are 96 bytes of plain 32-bit values.
        unsafe { std::mem::transmute(self) }
    }
}

struct View {
    ctx: &'static VkContext,
    raw: VkImageView,
}

impl View {
    fn new(ctx: &'static VkContext, image: VkImage, format: VkFormat, aspect: VkFlags) -> Result<Self, VkError> {
        let info = VkImageViewCreateInfo {
            sType: VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO,
            pNext: null(),
            flags: 0,
            image,
            viewType: VK_IMAGE_VIEW_TYPE_2D,
            format,
            components: VkComponentMapping::default(),
            subresourceRange: VkImageSubresourceRange::whole(aspect, 1, 1),
        };
        // SAFETY: a live image of that format, and the description lives through the call.
        let raw = VkError::output("vkCreateImageView", |out| unsafe {
            (ctx.dev.create_image_view)(ctx.device, &info, null(), out)
        })?;
        Ok(Self { ctx, raw })
    }
}

impl Drop for View {
    fn drop(&mut self) {
        // SAFETY: held until the command buffer that read through it completed.
        unsafe { (self.ctx.dev.destroy_image_view)(self.ctx.device, self.raw, null()) };
    }
}

pub(super) struct Rain {
    ctx: &'static VkContext,
    pass: Storage<4, 0, WORDS, 2>,
    /// Depth and motion vectors. Written and read in one command buffer per frame, all on one queue.
    images: Option<Arc<[OwnImage; 2]>>,
}

impl Rain {
    pub(super) fn new(ctx: &'static VkContext) -> Result<Self, String> {
        let pass = Storage::new(ctx, include_bytes!(concat!(env!("OUT_DIR"), "/rain.raw.spv")), "frame generation without rain")
            .map_err(|why| why.to_string())?;
        Ok(Self { ctx, pass, images: None })
    }

    pub(super) fn record(
        &mut self,
        cmd: VkCommandBuffer,
        [depth, motion]: [VkImageView; 2],
        size: [u32; 2],
        now: &Prepare,
        before: Option<&Prepare>,
    ) -> Result<Arc<[OwnImage; 2]>, String> {
        let ctx = self.ctx;
        if self.images.as_ref().is_none_or(|images| images[0].size != size) {
            let image = |format, what| {
                let usage = VK_IMAGE_USAGE_STORAGE_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT;
                OwnImage::new(ctx, size, format, usage, VK_IMAGE_ASPECT_COLOR_BIT, what)
            };
            self.images = Some(Arc::new([
                image(VK_FORMAT_R32_SFLOAT, "depth without rain")?,
                image(VK_FORMAT_R16G16_SFLOAT, "motion vectors without rain")?,
            ]));
        }
        let images = self.images.as_ref().map(Arc::clone).ok_or("no images")?;
        let params = Params::new(now, before, size).unwrap_or_default();
        let layouts = images.each_ref().map(|image| {
            image_barrier(image.image, image.range(), VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_LAYOUT_GENERAL)
        });
        barrier(ctx, cmd, &layouts);
        // SAFETY: a recording command buffer; the views and images are held until it completes.
        unsafe {
            let views = [depth, motion, images[0].view, images[1].view];
            self.pass.dispatch(cmd, views, [], params.words(), [size[0].div_ceil(8), size[1].div_ceil(8), 1]);
        }
        barrier(ctx, cmd, &[]);
        Ok(images)
    }
}

struct State {
    rain: Option<Rain>,
    /// The last frame, and the upscalings recorded before it.
    before: Option<(Prepare, u64)>,
    failed: bool,
}

static STATE: Mutex<State> = Mutex::new(State { rain: None, before: None, failed: false });

/// The depth and motion vectors for [`prepare`] and [`super::super::framegen::prepare`] to take in place of the title's,
/// in GENERAL; `None` to take the title's own.
pub fn without_rain(
    cmd: VkCommandBuffer,
    depth: &crate::upscaler::Image,
    motion: &crate::upscaler::Image,
    values: &Prepare,
) -> Option<[crate::upscaler::Image; 2]> {
    let mut state = lock(&STATE);
    if state.failed || paused() || !(generating() || crate::vk::framegen::switched_on()) {
        return None;
    }
    let size = [depth.description[2], depth.description[3]];
    let unlike = FFX_DISPLAY_RESOLUTION_MOTION_VECTORS | FFX_MOTION_VECTORS_JITTER_CANCELLATION | FFX_DEPTH_INVERTED;
    if values.upscaler_flags & unlike != FFX_DEPTH_INVERTED || size != [motion.description[2], motion.description[3]] {
        return None;
    }
    let ctx = crate::console_side::made_context()?;
    let (depth_format, depth_aspect) = input_format(&depth.description)?;
    let (motion_format, motion_aspect) = input_format(&motion.description)?;
    if motion_format != VK_FORMAT_R16G16_SFLOAT {
        return None;
    }
    let count = crate::upscaler::upscaler_dispatches();
    let before = state.before.replace((*values, count)).filter(|(_, last)| last + 1 == count).map(|(values, _)| values);
    let made = (|| {
        if state.rain.is_none() {
            state.rain = Some(Rain::new(ctx)?);
        }
        let rain = state.rain.as_mut().ok_or("no pass")?;
        let view = |image, format, aspect| View::new(ctx, image, format, aspect).map_err(|why| why.to_string());
        let views = [view(depth.image, depth_format, depth_aspect)?, view(motion.image, motion_format, motion_aspect)?];
        let images = rain.record(cmd, [views[0].raw, views[1].raw], size, values, before.as_ref())?;
        crate::console_side::hold(cmd, (views, Arc::clone(&images)));
        Ok::<_, String>(images)
    })();
    match made {
        Ok(images) => {
            let mut depth_description = depth.description;
            depth_description[7] = 0;
            Some([
                crate::upscaler::Image { image: images[0].image, description: depth_description },
                crate::upscaler::Image { image: images[1].image, description: motion.description },
            ])
        }
        Err(why) => {
            state.failed = true;
            tracing::warn!(%why, "Frame generation: raindrops stay in the title's depth and motion vectors");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RENDER: [u32; 2] = [1696, 960];

    fn frame(position: [f32; 3]) -> Prepare {
        Prepare {
            render: RENDER,
            jitter: [0.0; 2],
            motion_scale: [1.0; 2],
            near: 10000.0,
            far: 0.05,
            fov: 0.86,
            upscaler_flags: FFX_DEPTH_INVERTED,
            reset: false,
            // z up, looking along +y.
            camera: Some([position, [0.0, 0.0, 1.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]]),
            frame_ms: 10.0,
            metres: 1.0,
        }
    }

    /// Where a world point is on screen in pixels, and its depth.
    fn project(p: &Prepare, point: [f32; 3]) -> ([f32; 2], f32) {
        let origin = [0.0; 3];
        let to_clip = mul(&invert(&view_to_world(&p.camera.unwrap(), origin)).unwrap(), &projection(p, 1696.0 / 960.0).unwrap());
        let row = [point[0], point[1], point[2], 1.0];
        let c: [f32; 4] = std::array::from_fn(|j| (0..4).map(|i| row[i] * to_clip[i][j]).sum());
        ([(c[0] / c[3] + 1.0) * 848.0, (1.0 - c[1] / c[3]) * 480.0], c[2] / c[3])
    }

    /// `falls` of rain.comp for a point that was `was` and is `is`.
    fn falls(now: &Prepare, before: &Prepare, was: [f32; 3], is: [f32; 3]) -> bool {
        let p = Params::new(now, Some(before), RENDER).unwrap();
        let ((from, _), (to, d)) = (project(before, was), project(now, is));
        let ndc = |at: [f32; 2]| [at[0] / 848.0 - 1.0, 1.0 - at[1] / 480.0];
        let here = ndc(to);
        let point = [here[0], here[1], d, 1.0];
        let q: [f32; 4] = std::array::from_fn(|j| (0..4).map(|i| point[i] * p.to_previous[i][j]).sum());
        let at = [q[0] / q[3], q[1] / q[3]];
        let px = [848.0, -480.0];
        let own: [f32; 2] = std::array::from_fn(|i| (from[i] - to[i]) - (at[i] - here[i]) * px[i]);
        let up: [f32; 2] = std::array::from_fn(|i| (p.up[i] - at[i] * p.up[3]) * px[i]);
        let length = |v: [f32; 2]| v[0].hypot(v[1]);
        length(own) > 2.0 && own[0] * up[0] + own[1] * up[1] > 0.7 * length(own) * length(up)
    }

    #[test]
    fn only_what_falls_is_rain_however_the_camera_moves() {
        for step in [[0.0, 0.0, 0.0], [0.4, 0.0, 0.0], [0.0, 0.5, 0.0], [-0.2, -0.3, 0.3]] {
            let before = frame([100.0, 200.0, 30.0]);
            let now = frame(std::array::from_fn(|i| [100.0, 200.0, 30.0][i] + step[i]));
            let point = [101.0, 206.0, 30.5];
            let moved = |by: [f32; 3]| falls(&now, &before, point, std::array::from_fn(|i| point[i] + by[i]));
            assert!(moved([0.0, 0.0, -0.12]), "a drop, camera {step:?}");
            assert!(moved([0.05, 0.0, -0.12]), "a drop in wind, camera {step:?}");
            assert!(!moved([0.0; 3]), "a still point, camera {step:?}");
            assert!(!moved([0.2, 0.0, 0.0]), "a car crossing, camera {step:?}");
            assert!(!moved([0.0, 0.0, 0.12]), "something rising, camera {step:?}");
        }
    }

    #[test]
    fn a_frame_without_one_before_it_or_a_camera_is_copied() {
        let now = frame([0.0; 3]);
        assert!(Params::new(&now, Some(&now), RENDER).is_some());
        assert!(Params::new(&now, None, RENDER).is_none());
        assert!(Params::new(&Prepare { reset: true, ..now }, Some(&now), RENDER).is_none());
        assert!(Params::new(&Prepare { camera: None, ..now }, Some(&now), RENDER).is_none());
        assert!(Params::new(&now, Some(&Prepare { camera: None, ..now }), RENDER).is_none());
        assert!(Params::new(&now, Some(&now), [1000, 960]).is_none());
        assert_eq!(Params::default().size, [0; 2]);
    }
}
