use crate::frame_rate::Patched;
use crate::resolution::{Site, matches, write};

const MIB: u64 = 1 << 20;

pub(crate) const POOL_2: [Site; 2] = [
    Site { at: 0x6186268, what: "Series S pool 2's size", bytes: &[0x00, 0x00, 0xd0, 0x4f, 0, 0, 0, 0] },
    Site { at: 0x61862b8, what: "Series X pool 2's size", bytes: &[0x00, 0x00, 0x70, 0x89, 0, 0, 0, 0] },
];

pub(crate) const TRANSIENT: Site = Site {
    at: 0x1d488ac,
    what: "the transient pages (Series S, Series X)",
    bytes: &[0xb8, 0x90, 0x12, 0x00, 0x00, 0xbe, 0x60, 0x2c, 0x00, 0x00],
};

/// Pool 2's allocator hands out 32-bit offsets (0xffffffff for none): it takes less than 4 GiB.
const POOL_2_LARGEST_MB: u64 = 4095;

/// `graphics.preset = "ps5_pro"`: the PS5 Pro preset (Ultra BVH, RT sun and local shadows) needs pool 2 above the
/// Series X 2,199 MiB (its allocator asserts at +0x2219650) and about 835 MiB of transient (RT pool) pages at
/// 1440p, above Series X's 710; Hufflez's Linux build gives it 896 MiB of those (rt_pool_frames 0x3800). Its
/// graphics.gpu_heap writes 2,816 MiB for pool 2 by default, but its demand_slot2 mode (on by default) reserves
/// 3,840: with the Ultra overlay at a 2560x1440 render 2,816 was full 13 s into the boot (crash context "Game
/// Physical: 2841000192/2952790016", the assert above on a 2.6 MiB request).
const PS5_PRO_POOL_2_MB: u64 = 3840;
const PS5_PRO_TRANSIENT_MB: u64 = 896;

const TRANSIENT_LARGEST_MB: u64 = 4095;

const OWN_PIXELS: u64 = 2560 * 1440;
const MEASURED_PIXELS: u64 = 3840 * 2160;
const SERIES_X_POOL_2_MB: u64 = 2199;
const POOL_2_HELD_MB: u64 = 3223;
const SERIES_X_TRANSIENT_MB: u64 = 710;

/// A Series S pool 2 (1,277 MiB) holds an output up to 1920x1080: at 2560x1440, with the 3840x2160 UI overlay,
/// it refuses 8 MiB during Game Init (int3 at +0x2219650).
const SERIES_S_OUTPUT_PIXELS: u64 = 1920 * 1080;

pub(crate) fn outgrows_series_s((width, height): (u32, u32)) -> bool {
    u64::from(width) * u64::from(height) > SERIES_S_OUTPUT_PIXELS
}

pub fn render_size((width, height): (u32, u32), scale: f32) -> (u32, u32) {
    let side = |n: u32| ((n as f32 * scale) as u32) & !1;
    (side(width), side(height))
}

pub(crate) fn sized(pixels: u64) -> Option<(u64, u64)> {
    if pixels <= OWN_PIXELS {
        return None;
    }
    let delta = u128::from(pixels - OWN_PIXELS);
    let pool_2 = (u128::from(SERIES_X_POOL_2_MB)
        + u128::from(POOL_2_HELD_MB - SERIES_X_POOL_2_MB) * delta
            / u128::from(MEASURED_PIXELS - OWN_PIXELS))
        .clamp(u128::from(POOL_2_HELD_MB), u128::from(POOL_2_LARGEST_MB)) as u64;
    let need = 183 + 135 * u128::from(pixels) / 1_000_000;
    let transient = (need * 115)
        .div_ceil(100)
        .clamp(u128::from(SERIES_X_TRANSIENT_MB), u128::from(TRANSIENT_LARGEST_MB)) as u64;
    Some((pool_2, transient))
}

pub(crate) fn pool_2_code(mb: u64) -> Vec<u8> {
    (mb * MIB).to_le_bytes().to_vec()
}

pub(crate) fn transient_code(mb: u64) -> Vec<u8> {
    let pages = u32::try_from(mb * 16).expect("a size in range is under 2^32 pages");
    let mut code = vec![0xb8];
    code.extend(pages.to_le_bytes());
    code.push(0xbe);
    code.extend(pages.to_le_bytes());
    code
}

/// # Safety
/// As [`apply`]'s.
unsafe fn write_all(base: usize, size: usize, name: &str, asked: &[(&Site, Vec<u8>)]) -> bool {
    for (site, _) in asked {
        // SAFETY: the caller's promise.
        let found = unsafe { matches(base, size, site) };
        if found != Patched::Done {
            println!("{name}: not applied: {} at title+{:#x}: {found:?}", site.what, site.at);
            return false;
        }
    }
    for (site, code) in asked {
        // SAFETY: the caller's promise.
        let done = unsafe { write(base, size, site, code) };
        tracing::info!(site = format_args!("{:#x}", site.at), what = site.what, ?done, "{name}: patched");
        if done != Patched::Done {
            println!("{name}: not applied: {} at title+{:#x}: {done:?}", site.what, site.at);
            return false;
        }
    }
    true
}

/// # Safety
/// The image of `size` bytes at `base` stays mapped and no thread runs its code yet.
pub unsafe fn apply(base: usize, size: usize, output: (u32, u32), render: Option<(u32, u32)>, ps5_pro: bool) {
    let by_render = render.and_then(|(w, h)| sized(u64::from(w) * u64::from(h)).map(|s| (s, (w, h))));
    let (pool_2_mb, transient_mb, why) = match (by_render, ps5_pro) {
        (Some(((p, t), (w, h))), false) => (p, t, format!("for a {w}x{h} render")),
        (Some(((p, t), (w, h))), true) => (
            p.max(PS5_PRO_POOL_2_MB),
            t.max(PS5_PRO_TRANSIENT_MB),
            format!("for a {w}x{h} render and the PS5 Pro preset"),
        ),
        (None, true) => (PS5_PRO_POOL_2_MB, PS5_PRO_TRANSIENT_MB, "for the PS5 Pro preset".to_string()),
        (None, false) => {
            let code = pool_2_code(SERIES_X_POOL_2_MB);
            // SAFETY: the caller's promise.
            if outgrows_series_s(output) && unsafe { write_all(base, size, "pool 2", &[(&POOL_2[0], code)]) } {
                let (w, h) = output;
                println!("pool 2: {SERIES_X_POOL_2_MB} MiB as a Series S too for a {w}x{h} output, in place of 1277");
            }
            return;
        }
    };
    let code = pool_2_code(pool_2_mb);
    // SAFETY: the caller's promise.
    if unsafe { write_all(base, size, "pool 2", &[(&POOL_2[0], code.clone()), (&POOL_2[1], code)]) } {
        println!("pool 2: {pool_2_mb} MiB on either console {why}, in place of 2199 (Series X) and 1277 (Series S)");
    }
    let pages = transient_mb * 16;
    let room = crate::transient_pages::room();
    if pages > room {
        println!("transient pages: not applied: the title's page array holds {room} pages, not {pages}");
        return;
    }
    // SAFETY: the caller's promise.
    if unsafe { write_all(base, size, "transient pages", &[(&TRANSIENT, transient_code(transient_mb))]) } {
        println!("transient pages: {transient_mb} MiB on either console {why}, in place of 710 (Series X) and 297 (Series S)");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_series_s_takes_the_series_x_pool_2_only_above_1920x1080() {
        assert_eq!(pool_2_code(SERIES_X_POOL_2_MB), POOL_2[1].bytes, "the size a Series X holds");
        for (output, want) in [
            ((1280, 720), false),
            ((1920, 1080), false),
            ((1920, 1200), true),
            ((2560, 1440), true),
            ((3840, 2160), true),
        ] {
            assert_eq!(outgrows_series_s(output), want, "{output:?}");
        }
    }

    #[test]
    #[ignore = "title: needs the title's game_scarlett_master.exe in config.toml's game"]
    fn every_site_checks_out_on_the_title() {
        let image = crate::graphics_settings::title_image().expect("game in config.toml holds the title's exe");
        for site in POOL_2.iter().chain([&TRANSIENT]) {
            // SAFETY: a buffer holding the image.
            assert_eq!(unsafe { matches(image.as_ptr() as usize, image.len(), site) }, Patched::Done, "{}", site.what);
        }
    }
}
