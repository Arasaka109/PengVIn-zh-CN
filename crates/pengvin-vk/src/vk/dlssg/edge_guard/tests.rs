use super::*;

#[test]
fn motion_uses_active_extent_signed_scale_and_display_flag() {
    let params =
        |flags, size, scale| Params::checked([1920, 1080], size, [1280, 720], flags, scale);
    let full = FFX_DISPLAY_RESOLUTION_MOTION_VECTORS;
    assert_eq!(
        params(0, [1440, 810], [-1280., 720.]),
        Some(Params {
            active: [1280, 720],
            scale: [-1., 1.],
            depth: Depth::default(),
            correction: 0,
            old_scale: [0.; 2],
        })
    );
    assert_eq!(
        params(full, [1920, 1080], [1., -1.]).unwrap().scale,
        [1. / 1920., -1. / 1080.]
    );
    assert!(params(full, [1919, 1080], [1., 1.]).is_none());
    for bad in [f32::INFINITY, f32::NAN, 0.] {
        assert!(params(0, [1280, 720], [1., bad]).is_none());
    }
    assert!(Params::checked([1920, 1080], [1920, 1080], [0, 720], 0, [1., 1.]).is_none());
}

fn frame(flags: u32) -> Prepare {
    Prepare {
        render: [129, 65],
        jitter: [0.; 2],
        motion_scale: [1.; 2],
        near: 0.1,
        far: 1000.,
        fov: 1.,
        upscaler_flags: flags,
        reset: false,
        camera: None,
        frame_ms: 16.7,
        metres: 1.,
    }
}

#[test]
fn depth_uses_render_extent_and_single_aspect_float_views() {
    let mut v = frame(FFX_DISPLAY_RESOLUTION_MOTION_VECTORS);
    let colour = VK_IMAGE_ASPECT_COLOR_BIT;
    let depth = VK_IMAGE_ASPECT_DEPTH_BIT;
    for (format, aspect) in [
        (VK_FORMAT_R32_SFLOAT, colour),
        (VK_FORMAT_D32_SFLOAT, depth),
        (VK_FORMAT_D32_SFLOAT_S8_UINT, depth),
    ] {
        let d = Depth::checked(format, aspect, [134, 70], &v).unwrap();
        assert_eq!(d.active, v.render);
        for small in [[128, 65], [129, 64]] {
            assert!(Depth::checked(format, aspect, small, &v).is_none());
        }
    }
    for (format, aspect) in [
        (VK_FORMAT_R16G16_SFLOAT, colour),
        (VK_FORMAT_D32_SFLOAT, colour),
        (VK_FORMAT_R32_SFLOAT, depth),
        (
            VK_FORMAT_D32_SFLOAT_S8_UINT,
            depth | VK_IMAGE_ASPECT_STENCIL_BIT,
        ),
    ] {
        assert!(Depth::checked(format, aspect, v.render, &v).is_none());
    }
    v.render[1] = 0;
    assert!(Depth::checked(VK_FORMAT_R32_SFLOAT, colour, [134, 70], &v).is_none());
}

#[test]
fn depth_parameters_recover_relative_distance_from_device_z() {
    for inverted in [false, true] {
        for infinite in [false, true] {
            let mut v = frame(0);
            if infinite {
                v.upscaler_flags |= FFX_DEPTH_INFINITE;
                v.far = 0.;
            }
            if inverted {
                v.upscaler_flags |= FFX_DEPTH_INVERTED;
                std::mem::swap(&mut v.near, &mut v.far);
            }
            let d = Depth::checked(
                VK_FORMAT_R32_SFLOAT,
                VK_IMAGE_ASPECT_COLOR_BIT,
                v.render,
                &v,
            )
            .unwrap();
            let m = view_to_clip(v.fov, 2., 0.1, 1000., inverted, infinite);
            for z in [0.2, 10., 100.] {
                let raw = (z * m[2][2] + m[3][2]) / z;
                let t = if d.inverted == 1 { raw } else { 1. - raw };
                let relative = d.near_over_far + t * (1. - d.near_over_far);
                assert!((relative * z - 0.1).abs() < 0.0001, "{d:?} at {z}");
            }
        }
    }
}

#[test]
fn bad_depth_planes_decline_correction() {
    for (near, far) in [
        (0., 1000.),
        (0.1, 0.),
        (0.1, 0.1),
        (-1., 1.),
        (f32::NAN, 1.),
        (1., f32::NAN),
        (f32::INFINITY, f32::INFINITY),
    ] {
        let v = Prepare {
            near,
            far,
            ..frame(0)
        };
        let depth = Depth::checked(
            VK_FORMAT_R32_SFLOAT,
            VK_IMAGE_ASPECT_COLOR_BIT,
            v.render,
            &v,
        );
        assert!(depth.is_none());
    }
}

// Share the standalone device only between these tests. settings() lazily
// installs the tool defaults once. No title or FSR DLL is needed.
static DEVICE: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
#[ignore = "hardware: standalone Vulkan compute device (also runs on Lavapipe)"]
fn moving_lights() {
    let _device = DEVICE.lock().unwrap();
    crate::settings::settings();
    let ctx = VkContext::global().unwrap();
    let guard = Pipeline::new(ctx).unwrap();
    for (color_format, flags, depth_format) in [
        (VK_FORMAT_R8G8B8A8_UNORM, 0, VK_FORMAT_R32_SFLOAT),
        (
            VK_FORMAT_R8G8B8A8_UNORM,
            FFX_DEPTH_INVERTED | FFX_DEPTH_INFINITE,
            VK_FORMAT_D32_SFLOAT,
        ),
        (
            VK_FORMAT_B8G8R8A8_UNORM,
            FFX_DEPTH_INVERTED | FFX_DEPTH_INFINITE,
            VK_FORMAT_D32_SFLOAT,
        ),
    ] {
        run_lights(&guard, color_format, flags, depth_format);
    }
}

// Partial workgroups, 2x upscale, and distinct padded input strides.
const SIZE: [u32; 2] = [258, 130];
const N: usize = (SIZE[0] * SIZE[1]) as usize;
const DEPTH_START: usize = 2 * N + 132 * 68;
const COUNT: usize = DEPTH_START + 134 * 70;

fn run_guard(
    guard: &Pipeline,
    silhouette: bool,
    flags: u32,
    format: VkFormat,
    pixels: &[[u8; 4]],
) -> (Params, Vec<[u8; 4]>) {
    run_guard_color(
        guard,
        VK_FORMAT_R8G8B8A8_UNORM,
        silhouette,
        flags,
        format,
        pixels,
    )
}

fn run_guard_color(
    guard: &Pipeline,
    color_format: VkFormat,
    silhouette: bool,
    flags: u32,
    format: VkFormat,
    pixels: &[[u8; 4]],
) -> (Params, Vec<[u8; 4]>) {
    run_step(
        guard.ctx,
        color_format,
        silhouette,
        flags,
        format,
        pixels,
        |cmd, out, real, inputs, params| guard.record(cmd, out, real, inputs, params),
    )
}

fn swap_rb(p: [u8; 4]) -> [u8; 4] {
    [p[2], p[1], p[0], p[3]]
}

fn run_step(
    ctx: &'static VkContext,
    color_format: VkFormat,
    silhouette: bool,
    flags: u32,
    format: VkFormat,
    pixels: &[[u8; 4]],
    mut record: impl FnMut(VkCommandBuffer, &OwnImage, &OwnImage, &Arc<Inputs>, Params),
) -> (Params, Vec<[u8; 4]>) {
    let colour = VK_IMAGE_ASPECT_COLOR_BIT;
    let transfer = VK_IMAGE_USAGE_TRANSFER_DST_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT;
    let size = SIZE;
    let real = OwnImage::new(ctx, size, color_format, transfer, colour, "real").unwrap();
    let out = OwnImage::new(
        ctx,
        size,
        color_format,
        transfer | VK_IMAGE_USAGE_STORAGE_BIT,
        colour,
        "midpoint",
    )
    .unwrap();
    let motion = OwnImage::new(
        ctx,
        [132, 68],
        VK_FORMAT_R16G16_SFLOAT,
        transfer,
        colour,
        "motion",
    )
    .unwrap();
    let aspect = if format == VK_FORMAT_D32_SFLOAT {
        VK_IMAGE_ASPECT_DEPTH_BIT
    } else {
        colour
    };
    let depth = OwnImage::new(ctx, [134, 70], format, transfer, aspect, "depth").unwrap();
    let inputs = Arc::new(Inputs {
        motion,
        depth,
        descriptions: [[0; 8]; 2],
    });
    let mut v = frame(flags);
    let mut params = Params::new(size, &inputs, &v).unwrap();
    if !silhouette {
        params.correction = 0;
    }
    v.near = f32::NAN;
    assert!(Params::new(size, &inputs, &v).is_none());
    let host = VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT;
    assert_eq!(pixels.len(), COUNT);
    let bgra = color_format == VK_FORMAT_B8G8R8A8_UNORM;
    let mut upload = pixels.to_vec();
    if bgra {
        for p in &mut upload[..2 * N] {
            *p = swap_rb(*p);
        }
    }
    let staging = ctx
        .create_buffer(
            (COUNT * 4) as u64,
            VK_BUFFER_USAGE_TRANSFER_SRC_BIT,
            host,
            false,
        )
        .unwrap();
    let result = ctx
        .create_buffer(
            (N * 4) as u64,
            VK_BUFFER_USAGE_TRANSFER_DST_BIT,
            host,
            false,
        )
        .unwrap();
    // SAFETY: the mapped coherent allocation holds exactly COUNT texels.
    unsafe {
        std::ptr::copy_nonoverlapping(upload.as_ptr().cast::<u8>(), staging.mapped, 4 * COUNT);
    }
    let region = |offset: usize, [width, height]: [u32; 2], aspect| VkBufferImageCopy2 {
        sType: VK_STRUCTURE_TYPE_BUFFER_IMAGE_COPY_2,
        pNext: None,
        bufferOffset: (offset * 4) as u64,
        bufferRowLength: 0,
        bufferImageHeight: 0,
        imageSubresource: VkImageSubresourceLayers {
            aspectMask: aspect,
            mipLevel: 0,
            baseArrayLayer: 0,
            layerCount: 1,
        },
        imageOffset: VkOffset3D::default(),
        imageExtent: VkExtent3D {
            width,
            height,
            depth: 1,
        },
    };
    ctx.submit_one_shot(ctx.graphics_queue(), |cmd| {
        for (image, offset) in [
            (&real, 0),
            (&out, N),
            (&inputs.motion, 2 * N),
            (&inputs.depth, DEPTH_START),
        ] {
            barrier(ctx, cmd, &[image.to_general().unwrap()]);
            let r = region(offset, image.size, image.aspect);
            let info = VkCopyBufferToImageInfo2 {
                sType: VK_STRUCTURE_TYPE_COPY_BUFFER_TO_IMAGE_INFO_2,
                pNext: null(),
                srcBuffer: staging.buffer,
                dstImage: image.image,
                dstImageLayout: VK_IMAGE_LAYOUT_GENERAL,
                regionCount: 1,
                pRegions: &r,
            };
            // SAFETY: the source and destination are alive through submission.
            unsafe {
                (ctx.dev.cmd_copy_buffer_to_image2)(cmd, &info);
            }
        }
        barrier(ctx, cmd, &[]);
        record(cmd, &out, &real, &inputs, params);
        barrier(ctx, cmd, &[]);
        let r = region(0, size, colour);
        let info = VkCopyImageToBufferInfo2 {
            sType: VK_STRUCTURE_TYPE_COPY_IMAGE_TO_BUFFER_INFO_2,
            pNext: null(),
            srcImage: out.image,
            srcImageLayout: VK_IMAGE_LAYOUT_GENERAL,
            dstBuffer: result.buffer,
            regionCount: 1,
            pRegions: &r,
        };
        // SAFETY: the destination covers the complete image.
        unsafe {
            (ctx.dev.cmd_copy_image_to_buffer2)(cmd, &info);
        }
        barrier(ctx, cmd, &[]);
        Ok(())
    })
    .unwrap();
    // SAFETY: submission completed and the mapped buffer is coherent.
    let mut read =
        unsafe { std::slice::from_raw_parts(result.mapped.cast::<[u8; 4]>(), N) }.to_vec();
    if bgra {
        for p in &mut read {
            *p = swap_rb(*p);
        }
    }
    (params, read)
}

#[test]
#[ignore = "hardware: standalone Vulkan compute device (also runs on Lavapipe)"]
fn adaptive_repeats_the_current_endpoint_only_outside_the_moving_boundary() {
    let _device = DEVICE.lock().unwrap();
    crate::settings::settings();
    let ctx = VkContext::global().unwrap();
    let index = |x: usize, y: usize| y * 258 + x;
    let mid = [25, 25, 25, 73];
    let real = [80, 140, 200, 73];
    {
        let mut guard = Pipeline::new(ctx).unwrap();
        guard.enable_history(2);
        let mut step = |id: u64, x_half: u8, y_half: u8, pan: bool| {
            let mut pixels = vec![[0; 4]; COUNT];
            let current = if id == 1 {
                [11, 22, 33, 44]
            } else {
                [80, 140, 200, 44]
            };
            pixels[..N].fill(current);
            pixels[N..2 * N].fill(mid);
            // Active grid is 129 by 65. Leave the allocation padding blank.
            for y in 0..65 {
                for x in 0..129 {
                    let sign = if pan || x < 64 { 0 } else { 0x80 };
                    pixels[2 * N + 132 * y + x] = [0, x_half | sign, 0, y_half];
                }
            }
            pixels[DEPTH_START..].fill(0.4f32.to_le_bytes());
            let (_, result) = run_step(
                ctx,
                VK_FORMAT_B8G8R8A8_UNORM,
                true,
                0,
                VK_FORMAT_R32_SFLOAT,
                &pixels,
                |cmd, out, real, inputs, params| {
                    // Title frame 10 simulates a cut. The presenter still
                    // retires the slot but never records a correction.
                    if id != 10 {
                        guard.record_frame(cmd, out, real, inputs, params, id);
                    }
                    guard.finish(id as usize % 2, inputs);
                },
            );
            assert!(result.iter().all(|c| c[3] == mid[3]));
            result
        };
        // +/-8 and -4 half floats produce 16 px sideways, 8 px down.
        assert!(step(1, 0x48, 0xc4, false).iter().all(|c| *c == mid));
        let fast = step(2, 0x48, 0xc4, false);
        for (x, y) in [
            (0, 120),
            (257, 120),
            (129, 129),
            (129, 120),
            (19, 100),
            (238, 100),
        ] {
            let c = fast[index(x, y)];
            assert_eq!(c, real);
        }
        for (x, y) in [(0, 20), (129, 65), (129, 117), (25, 100)] {
            assert_eq!(fast[index(x, y)], mid);
        }
        // 4 px of lost midpoint support + 6.5 px safety + 2 px feather.
        let fade = fast[index(129, 118)];
        let expected: [u8; 3] = [53, 83, 113];
        assert!(
            (0..3).all(|c| fade[c].abs_diff(expected[c]) <= 1),
            "{fade:?}"
        );
        // Smaller travel leaves room for motion alignment on this
        // tiny target. The narrow feather stops before this pixel.
        step(3, 0x46, 0xc4, false);
        let aligned = step(4, 0x46, 0xc4, false);
        let near = aligned[index(22, 100)];
        assert!(near[0] > mid[0] && near[0] < real[0]);
        assert_eq!(aligned[index(5, 100)], real);
        assert_eq!(aligned[index(129, 65)], mid);
        // Repeated IDs, pure pan, stationary, and invalid flow never latch a hold.
        assert!(step(4, 0x48, 0xc4, false).iter().all(|c| *c == mid));
        step(5, 0x48, 0xc4, true);
        assert!(step(6, 0x48, 0xc4, true).iter().all(|c| *c == mid));
        assert!(step(7, 0, 0, false).iter().all(|c| *c == mid));
        assert!(step(8, 0x7e, 0x7e, false).iter().all(|c| *c == mid));
        step(9, 0x48, 0xc4, false);
        for frame in [10, 11] {
            assert!(step(frame, 0x48, 0xc4, false).iter().all(|c| *c == mid));
        }
        assert_eq!(step(12, 0x48, 0xc4, false)[index(129, 129)], real);
    }
}

fn run_lights(guard: &Pipeline, color_format: VkFormat, flags: u32, format: VkFormat) {
    let lamp = [245, 35, 24, 177];
    let mut pixels = vec![[0u8; 4]; COUNT];
    let idx = |x: usize, y: usize| y * 258 + x;
    // The light at x=16 moves right by 16 pixels. The real endpoint
    // supports it at x=24. x=8 is an unsupported extra red streak.
    pixels[idx(24, 60)] = lamp;
    for (x, y) in [
        (8, 60),
        (16, 60),
        (129, 60),
        (8, 66),
        (8, 72),
        (8, 78),
        (8, 84),
        (8, 90),
        (249, 60),
        (8, 96),
    ] {
        pixels[N + idx(x, y)] = lamp;
    }
    pixels[N + idx(8, 96)] = [40, 30, 20, 177];
    for y in (6..=54).step_by(6).chain((102..=126).step_by(6)) {
        pixels[N + idx(8, y)] = lamp;
    }
    pixels[idx(18, 30)] = lamp; // true lamp two pixels from predicted centre
    pixels[idx(17, 36)] = [80, 80, 80, 255]; // a real car edge below the lamp peak
    pixels[N + idx(8, 54)] = [70, 60, 50, 177]; // dark bodywork
    pixels[N + idx(2, 60)] = lamp; // previous endpoint outside
    pixels[N + idx(249, 129)] = lamp; // current endpoint at the last texel
    pixels[N + idx(249, 120)] = lamp;
    pixels[idx(257, 120)] = lamp; // supported on the last column
    pixels[N + idx(248, 18)] = lamp; // refinement leaves the viewport
    pixels[N + idx(16, 18)] = lamp; // refined endpoint has competing flow
    // A neutral, unsupported bright shoulder over a uniform dark panel.
    pixels[N + idx(249, 6)] = [165, 158, 152, 111];
    for y in 4..=8 {
        for x in 239..=243 {
            pixels[idx(x, y)] = [65, 65, 65, 255];
        }
    }
    // Depth and motion have different padded strides. All active
    // depth starts on the same distant surface. Padding stays invalid.
    for y in 0..65 {
        for x in 0..129 {
            let d: f32 = match (x, y) {
                (8, 3) => 0.9999,   // endpoint behind seed, identical motion
                (6, 6) => 0.5,      // foreground crossing between endpoints
                (9, 9) => 0.99,     // nearby silhouette
                (4, 21) => 0.99891, // modest depth gradient
                (8, 51) if format == VK_FORMAT_R32_SFLOAT => f32::NAN,
                (8, 54) if format == VK_FORMAT_R32_SFLOAT => 1.2,
                (8, 57) if format == VK_FORMAT_R32_SFLOAT => -0.1,
                (8, 60) if format == VK_FORMAT_R32_SFLOAT => f32::INFINITY,
                (8, 51..=63) => 1.0,
                _ => 0.999,
            };
            let raw = if flags & FFX_DEPTH_INVERTED != 0 {
                1. - d
            } else {
                d
            };
            pixels[DEPTH_START + y * 134 + x] = raw.to_le_bytes();
        }
    }
    for y in 0..65 {
        for x in 0..129 {
            let mv: u16 = match (x, y) {
                (9, 12) => 0,                       // competing flow beside endpoint
                (9, 24) => 0xc700,                  // one pixel of midpoint error
                (128, 9) => 0xc900,                 // -10, refined projection offscreen
                (12, 9) => 0xc700,                  // first estimate moves by -7
                (11, 9) => 0,                       // final estimate lands here
                (_, 33) => 0,                       // stationary
                (_, 36) => 0x7e00,                  // NaN
                (8, 39) => 0,                       // motion discontinuity at endpoint
                (_, 42) => 0xb800,                  // -0.5 render pixels
                (_, 44..=46) => 0xc000,             // -2 render pixels
                (100.., 2..=4 | 29..=31) => 0x4800, // opposite direction
                _ => 0xc800,                        // -8 render pixels
            };
            let [lo, hi] = mv.to_le_bytes();
            pixels[2 * N + y * 132 + x] = [lo, hi, 0, 0];
        }
    }
    pixels[N + idx(253, 60)] = lamp;
    pixels[2 * N + 30 * 132 + 126] = [0, 0xc8, 0, 0]; // projection offscreen
    let (params, read) = run_guard_color(guard, color_format, true, flags, format, &pixels);
    for (i, &pixel) in read.iter().enumerate() {
        let pos = (i % 258, i / 258);
        let original = pixels[N + i];
        assert_eq!(pixel[3], original[3], "{pos:?} alpha");
        assert!(
            (0..3).all(|c| pixel[c] <= original[c]),
            "{pos:?} brightened"
        );
        let red = pixel[0];
        match pos {
            (8, 60) | (249, 60) => {
                let expected = 45..=49;
                assert!(expected.contains(&red), "{params:?} {pos:?} {pixel:?}");
            }
            (8, 90) => assert!((215..=230).contains(&red), "{pixel:?}"),
            (249, 6) => {
                let expected = 82..=87;
                assert!(expected.contains(&red), "{pixel:?}");
            }
            (8, 6..=54 | 102..=126) | (2, 60) | (16, 18) if original[0] > 0 => {
                assert!(red < original[0], "{pos:?} {pixel:?}");
            }
            _ => assert_eq!(pixel, original, "{params:?} {pos:?}"),
        }
    }
}

#[test]
#[ignore = "hardware: standalone Vulkan compute device (also runs on Lavapipe)"]
fn shadow_residual() {
    let _device = DEVICE.lock().unwrap();
    crate::settings::settings();
    let guard = Pipeline::new(VkContext::global().unwrap()).unwrap();
    let idx = |x: usize, y: usize| y * 258 + x;
    let mv = |x: usize, y: usize| 2 * N + (y / 2) * 132 + x / 2;
    let z = |x: usize, y: usize| DEPTH_START + (y / 2) * 134 + x / 2;
    let fast = [0, 0, 0, 0xcd]; // -20 render pixels vertically
    let slow = [0, 0x44, 0, 0x40]; // +4 horizontally, +2 vertically
    let mixed = [96, 88, 82, 71];
    let lamp = [239, 48, 25, 255];
    for flags in [0, FFX_DEPTH_INVERTED | FFX_DEPTH_INFINITE] {
        let format = if flags == 0 {
            VK_FORMAT_R32_SFLOAT
        } else {
            VK_FORMAT_D32_SFLOAT
        };
        let depth = |d: f32| (if flags == 0 { d } else { 1. - d }).to_le_bytes();
        let mut pixels = vec![[0; 4]; COUNT];
        // A shadow under a moving foreground. Only the far end of the
        // fast road is lit, with a smooth transition over several pixels.
        for y in 0..130 {
            for x in 0..258 {
                let front = y < 100;
                pixels[mv(x, y)] = if front { slow } else { fast };
                pixels[z(x, y)] = depth(if front { 0.9945 } else { 0.995 });
                let lift = y.saturating_sub(120) as u8 * 6;
                pixels[idx(x, y)] = [40 + lift, 36 + lift, 32 + lift, 255];
            }
        }
        // y=112 projects offscreen, y=106 onto the ramp at y=126.
        for x in (16..=224).step_by(16) {
            let y = if matches!(x, 32 | 64 | 176 | 224) {
                106
            } else {
                112
            };
            pixels[N + idx(x, y)] = mixed;
        }
        for x in 46..=50 {
            for y in 120..130 {
                // A sharp moving edge with the same endpoint colours.
                let v = if y >= 125 { 94 } else { 40 };
                pixels[idx(x, y)] = [v, v - 4, v - 8, 255];
            }
        }
        for x in 62..=66 {
            pixels[idx(x, 127)] = [190, 190, 190, 255]; // painted stripe
        }
        pixels[idx(76, 110)] = lamp; // slow projection from (80,112)
        pixels[idx(98, 113)] = [90, 90, 90, 255]; // local texture
        pixels[idx(112, 129)] = lamp; // light at the visible border
        pixels[mv(128, 120)] = slow; // competing flow halfway to the border
        pixels[z(144, 120)] = depth(0.98); // intervening surface
        pixels[N + idx(160, 112)] = [154, 86, 78, 53]; // coloured light
        pixels[mv(176, 126)] = [0, 0, 0x80, 0xcd]; // -22, refined y=128
        pixels[mv(176, 128)] = [0, 0, 0x80, 0xcd];
        pixels[idx(176, 129)] = lamp; // beyond the first footprint
        pixels[mv(192, 92)] = fast; // no slower layer
        pixels[z(208, 92)] = depth(0.995); // no nearer layer
        pixels[mv(224, 126)] = [0, 0, 0x80, 0xcd];
        pixels[mv(224, 128)] = slow; // crossing at the refined projection

        let edge = run_guard(&guard, false, flags, format, &pixels).1;
        let corrected = run_guard(&guard, true, flags, format, &pixels).1;
        for (i, &pixel) in corrected.iter().enumerate() {
            let pos = (i % 258, i / 258);
            let original = pixels[N + i];
            assert_eq!(edge[i], original, "{pos:?} edge");
            assert_eq!(pixel[3], original[3], "{pos:?} alpha");
            match pos {
                (16, 112) | (32, 106) => {
                    for c in 0..3 {
                        let dark = pixels[i][c];
                        assert!(
                            (dark + 9..=dark + 25).contains(&pixel[c]),
                            "{pos:?} {pixel:?}"
                        );
                    }
                }
                _ => assert_eq!(pixel, original, "{pos:?}"),
            }
        }
    }
}

#[test]
#[ignore = "hardware: standalone Vulkan compute device (also runs on Lavapipe)"]
fn silhouette_background() {
    let _device = DEVICE.lock().unwrap();
    crate::settings::settings();
    let guard = Pipeline::new(VkContext::global().unwrap()).unwrap();
    for flags in [0, FFX_DEPTH_INVERTED | FFX_DEPTH_INFINITE] {
        let reversed = flags != 0;
        let format = if reversed {
            VK_FORMAT_D32_SFLOAT
        } else {
            VK_FORMAT_R32_SFLOAT
        };
        let depth = |d: f32| (if reversed { 1. - d } else { d }).to_le_bytes();
        let idx = |x: usize, y: usize| y * 258 + x;
        let mv = |x: usize, y: usize| 2 * N + (y / 2) * 132 + x / 2;
        let z = |x: usize, y: usize| DEPTH_START + (y / 2) * 134 + x / 2;
        let fast = [0, 0, 0x20, 0xc9]; // -10.25 render pixels, vertically
        let slow = [0, 0, 0, 0xb8]; // -0.5
        let panel = [45, 210, 232, 153];
        let lamp = [248, 48, 30, 79];
        let mut pixels = vec![[0; 4]; COUNT];
        // A slow panel with a real lamp. The background moves down.
        // Its low contrast pattern distinguishes the fractional sample
        // at y=70.25 from the current pixel and either nearest tap.
        for y in 0..130 {
            for x in 0..258 {
                let front = (60..200).contains(&x) && (38..56).contains(&y);
                pixels[mv(x, y)] = if front { slow } else { fast };
                pixels[z(x, y)] = depth(if front { 0.98 } else { 0.995 });
                pixels[idx(x, y)] = if front {
                    if (76..84).contains(&x) { lamp } else { panel }
                } else {
                    let r = match y {
                        70 => 20,
                        71 => 36,
                        _ => 28,
                    };
                    [r, 24, 27, 255]
                };
                pixels[N + idx(x, y)] = pixels[idx(x, y)];
            }
        }
        // Interior controls, including a partially mixed duplicate.
        pixels[N + idx(68, 60)] = [38, 145, 160, 17];
        pixels[N + idx(80, 60)] = lamp;
        pixels[N + idx(72, 60)] = panel;
        pixels[mv(72, 50)] = [0, 0, 0, 0xc0]; // -2, reduced confidence

        // Orthogonal motion with opposite sign. Previous endpoint is
        // on the right, the clean source is on the left.
        for y in 80..94 {
            for x in 84..106 {
                pixels[mv(x, y)] = [0x20, 0x49, 0, 0];
            }
            for x in 106..118 {
                pixels[mv(x, y)] = [0; 4];
                pixels[z(x, y)] = depth(0.98);
                pixels[idx(x, y)] = panel;
                pixels[N + idx(x, y)] = panel;
            }
        }
        pixels[N + idx(100, 86)] = panel;

        for x in (88..=192).step_by(8) {
            pixels[N + idx(x, 60)] = panel;
        }
        pixels[idx(90, 70)] = lamp; // supported at source + two
        pixels[idx(96, 61)] = lamp; // supported at current position
        pixels[N + idx(104, 60)] = [9, 9, 9, 77]; // shadow
        pixels[N + idx(112, 60)] = lamp; // unrelated hue
        pixels[mv(120, 50)] = fast; // same flow despite depth edge
        pixels[z(128, 50)] = depth(0.995); // same depth despite flow edge
        pixels[z(136, 50)] = depth(0.999); // wrong depth order
        pixels[z(144, 70)] = depth(1.0); // invalid source
        pixels[mv(152, 70)] = [0, 0, 0, 0x7e]; // NaN
        pixels[mv(160, 65)] = slow; // flow crossing
        pixels[z(168, 65)] = depth(0.98); // intermediate occluder
        pixels[mv(178, 70)] = slow; // competing flow beside source
        pixels[z(186, 60)] = depth(0.98); // mixed target footprint
        pixels[idx(192, 69)] = [93, 93, 93, 255]; // high contrast texture
        pixels[N + idx(128, 121)] = panel; // source offscreen
        pixels[idx(128, 111)] = panel;
        pixels[z(128, 111)] = depth(0.98);
        pixels[mv(128, 111)] = slow;
        // Visible end of an occluded fast surface. The projected
        // midpoint would be below the image. -20 render pixels and
        // -5 render pixels give appreciable motion in both layers.
        for x in 140..222 {
            for y in 88..130 {
                let front = y < 108;
                pixels[mv(x, y)] = if front {
                    [0, 0, 0, 0xc5]
                } else {
                    [0, 0, 0, 0xcd]
                };
                pixels[z(x, y)] = depth(if front { 0.9945 } else { 0.995 });
            }
        }
        for x in (148..=212).step_by(8) {
            pixels[N + idx(x, 122)] = [150, 147, 141, 61];
        }
        pixels[idx(156, 121)] = lamp; // supported locally
        pixels[idx(164, 129)] = lamp; // supported at the border
        pixels[mv(172, 102)] = [0, 0, 0, 0xcd]; // no motion separation
        pixels[z(180, 102)] = depth(0.995); // no depth separation
        pixels[z(188, 129)] = depth(1.0); // missing border depth
        pixels[mv(196, 127)] = slow; // -5 render pixels puts the display anchor at 122 + 5
        pixels[idx(204, 124)] = [90, 90, 90, 255]; // texture
        pixels[N + idx(212, 122)] = [18, 16, 15, 63]; // no bright leak
        pixels[N + idx(8, 60)] = lamp; // ordinary peripheral excess

        let run = |s| run_guard(&guard, s, flags, format, &pixels).1;
        let edge = run(false);
        let corrected = run(true);
        for (i, &pixel) in corrected.iter().enumerate() {
            let pos = (i % 258, i / 258);
            let original = pixels[N + i];
            assert_eq!(pixel[3], original[3], "{pos:?} alpha");
            if pos == (8, 60) {
                assert!(edge[i][0] < lamp[0]);
                assert_eq!(pixel, edge[i]);
                continue;
            }
            assert_eq!(edge[i], original, "{pos:?} edge");
            match pos {
                // At 20px smoothstep(12,22,20) gives 89.6% correction.
                (148, 122) => assert_eq!(&pixel[..3], &[49, 45, 47]),
                _ => assert_eq!(pixel, original, "{pos:?}"),
            }
        }
    }
}

#[test]
#[ignore = "hardware: standalone Vulkan compute device (also runs on Lavapipe)"]
fn road_seam() {
    let _device = DEVICE.lock().unwrap();
    crate::settings::settings();
    let guard = Pipeline::new(VkContext::global().unwrap()).unwrap();
    let idx = |x: usize, y: usize| y * 258 + x;
    let mv = |x: usize, y: usize| 2 * N + (y / 2) * 132 + x / 2;
    let z = |x: usize, y: usize| DEPTH_START + (y / 2) * 134 + x / 2;
    let grey = |v| [v, v, v, 73];
    let mut pixels = vec![[0; 4]; COUNT];
    for y in 0..130 {
        for x in 0..258 {
            pixels[idx(x, y)] = [130, 130, 130, 255];
            pixels[N + idx(x, y)] = grey(130);
            pixels[z(x, y)] = 0.995_f32.to_le_bytes();
            pixels[mv(x, y)] = if x < 128 {
                [0, 0x4f, 0, 0] // +28 render pixels, outflow to the left
            } else {
                [0x20, 0xce, 0, 0] // -24.5 render pixels, outflow to the right
            };
        }
    }

    // The current endpoint drops out between x=28 and x=27. A
    // constant offset on another row exposes any new step at either
    // end of the treatment. The real surface itself stays flat.
    for x in 0..64 {
        pixels[N + idx(x, 8)] = grey(if x < 28 { 118 } else { 142 });
        pixels[N + idx(x, 12)] = grey(142);
    }
    // Opposite motion, fractional source at x=254.5. Neither nearest
    // texel alone would produce the expected midpoint.
    pixels[idx(254, 16)] = grey(123);
    pixels[idx(255, 16)] = grey(137);
    pixels[N + idx(230, 16)] = grey(142);

    for y in (24..=112).step_by(8) {
        pixels[N + idx(28, y)] = grey(142);
    }
    pixels[idx(1, 24)] = grey(215); // painted line beside projection
    pixels[idx(28, 33)] = grey(62); // edge beside seed
    pixels[idx(56, 40)] = [242, 42, 26, 255]; // inward lamp
    pixels[z(2, 48)] = 0.98_f32.to_le_bytes(); // mixed source
    pixels[mv(30, 56)] = [0; 4]; // competing motion beside seed
    pixels[z(14, 64)] = 0.98_f32.to_le_bytes(); // occluder along path
    pixels[mv(56, 72)] = [0, 0x7e, 0, 0]; // NaN
    pixels[z(0, 80)] = 1.0_f32.to_le_bytes(); // clear depth
    pixels[mv(28, 88)] = [0; 4]; // stationary
    pixels[N + idx(28, 96)] = [142, 50, 50, 73]; // saturated feature
    pixels[N + idx(28, 104)] = grey(98); // unsupported dark line
    pixels[mv(28, 112)] = [0, 0x48, 0, 0]; // too slow

    // A lit surface with a darker projection must not take a large
    // step down in brightness. Leave a dim, low-contrast stripe alone.
    for x in 0..=1 {
        pixels[idx(x, 120)] = grey(98);
    }
    pixels[N + idx(28, 120)] = grey(142);
    for x in 0..258 {
        pixels[idx(x, 124)] = grey(60);
        pixels[N + idx(x, 124)] = grey(60);
    }
    pixels[N + idx(28, 124)] = grey(74);

    let run = |s| run_guard(&guard, s, 0, VK_FORMAT_R32_SFLOAT, &pixels).1;
    let edge = run(false);
    let corrected = run(true);
    for (i, &pixel) in corrected.iter().enumerate() {
        let pos = (i % 258, i / 258);
        let original = pixels[N + i];
        assert_eq!(edge[i], original, "{pos:?} edge");
        assert_eq!(pixel[3], original[3], "{pos:?} alpha");
        match pos {
            // Outward projections also clamp to the darker edge here.
            (16..=27 | 29, 120) => assert!((118..=130).contains(&pixel[0]), "{pos:?}"),
            (28, 120) => assert!((130..=142).contains(&pixel[0]), "{pos:?} {pixel:?}"),
            (27, 8) | (229, 16) => assert_eq!(pixel, grey(127)),
            (28, 8) | (230..=231, 16) => assert_eq!(pixel, grey(133)),
            (13..=26, 8) => assert!((118..=127).contains(&pixel[0]), "{pos:?}"),
            (29..=51, 8) | (13..=51, 12) => {
                assert!((133..=142).contains(&pixel[0]), "{pos:?}");
                assert!(pixel[0].abs_diff(corrected[i - 1][0]) <= 2, "{pos:?}");
            }
            _ => assert_eq!(pixel, original, "{pos:?}"),
        }
    }
}
