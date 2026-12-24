//! Level of Detail: writes the title's `advancedGraphics.lodScale`, `graphics.lod_scale` or its preset's, into its
//! settings in memory at launch and holds its runtime world LOD scale at that value. Once the pause menu's row
//! changes it, `SettingsManager::set` carries it instead.
//!
//! The title keeps its settings manager behind `g_settings_manager_holder` (+8 the manager). The manager holds four
//! copies of the settings, at +0xC98, +0x1390, +0x1A88 and +0x2180, each with `advancedGraphics` at +0x90; in it
//! `lodScale` is at +0x44 and the texture LOD scales follow (+0x4C 0.25 `Mat_High`, +0x68 2.0 `LOD`). Its parser
//! allows `lodScale` from 0.1 to 1.0 only, and the title ignores the value in `settings.xml`, so this writes it in
//! place, from the streaming tick, and logs what each copy held before.
//!
//! `CSystemSettings_Apply` (+0x2243612) copies `advancedGraphics.lodScale` to the runtime world LOD scale global at
//! +0xA15E200, which per-frame LOD evaluation (`+0x45F460`, `+0x3E571F0`) reads. Later during startup, LOD init
//! (`+0x1DF5040`) broadcasts 1.0 over +0xA15E200..+0xA15E20C, overwriting the launch value (and a saved profile load
//! applies its parser-clamped value there too). Holding +0xA15E200 on the streaming tick keeps the launch value live
//! without interfering once the pause menu or console takes over via `SettingsManager::set`.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use super::{At, get};

const HOLDER: usize = 0xAAD_3CE0;
const WORLD_SCALE: usize = 0xA15_E200;
const COPIES: [usize; 4] = [0xC98, 0x1390, 0x1A88, 0x2180];
const ADVANCED: usize = 0x90;
const WORLD_SCALE_LOG_LIMIT: u32 = 4;

struct State {
    /// The value last logged for the settings copies, so each new one is logged once.
    logged: AtomicU32,
    /// Set once a value other than the title's own was written: from then on 1.0 is written back too.
    wrote: AtomicBool,
    /// Number of runtime world LOD scale restorations logged so far.
    world_logs: AtomicU32,
}

impl State {
    const fn new() -> Self {
        Self {
            logged: AtomicU32::new(0),
            wrote: AtomicBool::new(false),
            world_logs: AtomicU32::new(0),
        }
    }
}

static STATE: State = State::new();

pub(super) fn apply(t: &At) {
    // SAFETY: the title's holder, its manager, settings copies, and runtime world LOD scale global.
    unsafe {
        apply_to(
            t.addr(HOLDER),
            t.addr(WORLD_SCALE),
            (t.launch_lod)(),
            &STATE,
        )
    };
}

/// # Safety
/// `world_scale_addr` points to a readable/writable `f32`, and `holder_addr` points to a readable pointer
/// (either null or pointing to a `SettingsManager` holder layout matching the title's).
unsafe fn apply_to(
    holder_addr: usize,
    world_scale_addr: usize,
    launch_lod: Option<f32>,
    state: &State,
) {
    // A pick goes through `SettingsManager::set` (pengvin_menu::engine), which sees it only if the copies still hold the old value.
    let Some(scale) = launch_lod else { return };
    if !scale.is_finite() || scale <= 0.0 {
        return;
    }
    if scale == 1.0 && !state.wrote.load(Ordering::Relaxed) {
        return;
    }
    // SAFETY: by the caller.
    unsafe {
        hold_world_scale(world_scale_addr, scale, state);
        let holder = get::<usize>(holder_addr);
        if holder == 0 {
            return;
        }
        let manager = get::<usize>(holder + 8);
        if manager == 0 {
            return;
        }
        let first = state.logged.swap(scale.to_bits(), Ordering::Relaxed) != scale.to_bits();
        for (i, copy) in COPIES.into_iter().enumerate() {
            let advanced = manager + copy + ADVANCED;
            let (lod, high, lod_tex) = (
                get::<f32>(advanced + 0x44),
                get::<f32>(advanced + 0x4C),
                get::<f32>(advanced + 0x68),
            );
            if first {
                tracing::info!(
                    "lod_scale: settings copy {i} held lodScale {lod}, Mat_High {high}, LOD {lod_tex}; writing {scale}"
                );
            }
            // Only a copy laid out as expected: texLodScale_Mat_High is 0.25 and texLodScale_LOD 2.0 by default.
            if high == 0.25 && lod_tex == 2.0 && lod != scale {
                ((advanced + 0x44) as *mut f32).write_unaligned(scale);
                state.wrote.store(true, Ordering::Relaxed);
            }
        }
    }
}

/// # Safety
/// `world_scale_addr` points to the title's runtime world LOD scale `f32`.
unsafe fn hold_world_scale(world_scale_addr: usize, scale: f32, state: &State) {
    let at = world_scale_addr as *mut u32;
    let want = scale.to_bits();
    // SAFETY: the title's f32 global, written at the width of CSystemSettings_Apply's vmovss store.
    let was = unsafe { at.read_volatile() };
    if was != want {
        // SAFETY: as above.
        unsafe { at.write_volatile(want) };
        state.wrote.store(true, Ordering::Relaxed);
        if state.world_logs.fetch_add(1, Ordering::Relaxed) < WORLD_SCALE_LOG_LIMIT {
            tracing::info!(
                "lod_scale: world LOD scale set to {scale} (was {})",
                f32::from_bits(was)
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FakeSettings {
        manager: Vec<u8>,
        holder: [usize; 2],
        holder_ptr: usize,
        world_scale: u32,
    }

    impl FakeSettings {
        fn new(initial_world: f32, initial_copy_lod: f32) -> Self {
            let mut manager = vec![0u8; 0x2400];
            for copy in COPIES {
                let adv = copy + ADVANCED;
                manager[adv + 0x44..adv + 0x48].copy_from_slice(&initial_copy_lod.to_le_bytes());
                manager[adv + 0x4C..adv + 0x50].copy_from_slice(&0.25f32.to_le_bytes());
                manager[adv + 0x68..adv + 0x6C].copy_from_slice(&2.0f32.to_le_bytes());
            }
            let manager_ptr = manager.as_mut_ptr() as usize;
            Self {
                manager,
                holder: [0, manager_ptr],
                holder_ptr: 0,
                world_scale: initial_world.to_bits(),
            }
        }

        fn wire(&mut self) -> (usize, usize) {
            self.holder[1] = self.manager.as_mut_ptr() as usize;
            self.holder_ptr = self.holder.as_ptr() as usize;
            (
                &raw const self.holder_ptr as usize,
                &raw mut self.world_scale as usize,
            )
        }

        fn world(&self) -> f32 {
            f32::from_bits(self.world_scale)
        }

        fn copies(&self) -> [f32; 4] {
            COPIES.map(|copy| {
                let off = copy + ADVANCED + 0x44;
                f32::from_le_bytes(self.manager[off..off + 4].try_into().unwrap())
            })
        }
    }

    #[test]
    fn launch_lod_holds_world_scale_and_settings_copies() {
        let state = State::new();
        let mut fake = FakeSettings::new(1.0, 1.0);
        let (holder, world) = fake.wire();

        // Default 1.0 does nothing before any non-default write.
        unsafe { apply_to(holder, world, Some(1.0), &state) };
        assert!(!state.wrote.load(Ordering::Relaxed));
        assert_eq!(fake.world(), 1.0);
        assert_eq!(fake.copies(), [1.0; 4]);

        // Launch scale writes both the runtime global and every settings copy.
        unsafe { apply_to(holder, world, Some(1.5), &state) };
        assert_eq!(fake.world(), 1.5);
        assert_eq!(fake.copies(), [1.5; 4]);

        // If title startup resets the runtime global to 1.0 (or 0.0), the next tick restores it.
        fake.world_scale = 1.0f32.to_bits();
        unsafe { apply_to(holder, world, Some(1.5), &state) };
        assert_eq!(fake.world(), 1.5);

        fake.world_scale = 0.0f32.to_bits();
        unsafe { apply_to(holder, world, Some(1.5), &state) };
        assert_eq!(fake.world(), 1.5);

        // Once the menu takes over (`None`), neither the global nor the copies are overwritten.
        fake.world_scale = 0.75f32.to_bits();
        unsafe { apply_to(holder, world, None, &state) };
        assert_eq!(fake.world(), 0.75);
        assert_eq!(fake.copies(), [1.5; 4]);

        // Returning to 1.0 after a write restores 1.0 everywhere.
        unsafe { apply_to(holder, world, Some(1.0), &state) };
        assert_eq!(fake.world(), 1.0);
        assert_eq!(fake.copies(), [1.0; 4]);
    }

    #[test]
    fn non_positive_and_non_finite_scales_never_overwrite_world_scale() {
        let cases = [
            ("zero", 0.0f32),
            ("negative", -1.5),
            ("nan", f32::NAN),
            ("inf", f32::INFINITY),
            ("neg_inf", f32::NEG_INFINITY),
        ];
        for (name, bad) in cases {
            let state = State::new();
            let mut fake = FakeSettings::new(1.0, 1.0);
            let (holder, world) = fake.wire();
            unsafe { apply_to(holder, world, Some(bad), &state) };
            assert_eq!(fake.world(), 1.0, "case {name}");
            assert_eq!(fake.copies(), [1.0; 4], "case {name}");
        }
    }

    #[test]
    fn world_scale_is_updated_even_when_settings_holder_is_null() {
        let state = State::new();
        let holder_ptr: usize = 0;
        let mut world_scale = 1.0f32.to_bits();
        unsafe {
            apply_to(
                &raw const holder_ptr as usize,
                &raw mut world_scale as usize,
                Some(1.25),
                &state,
            );
        }
        assert_eq!(f32::from_bits(world_scale), 1.25);
    }

    #[test]
    #[ignore = "title: needs the title's game_scarlett_master.exe in config.toml's game"]
    fn world_scale_global_matches_title_apply_and_init_stores() {
        let image = crate::graphics_settings::title_image()
            .expect("game in config.toml holds the title's exe");
        // CSystemSettings_Apply: `vmovss xmm0, [rsi+0xd4]; vmovss [rip+disp], xmm0` -> WORLD_SCALE.
        let apply_at = 0x224_360a;
        assert_eq!(
            &image[apply_at..apply_at + 12],
            &[
                0xc5, 0xfa, 0x10, 0x86, 0xd4, 0x00, 0x00, 0x00, 0xc5, 0xfa, 0x11, 0x05
            ]
        );
        let apply_disp =
            i32::from_le_bytes(image[apply_at + 12..apply_at + 16].try_into().unwrap());
        assert_eq!(
            (apply_at as i64 + 16 + i64::from(apply_disp)) as usize,
            WORLD_SCALE
        );

        // CLodScale::Init: `vmovups [rip+disp], xmm0` -> WORLD_SCALE (broadcasts 1.0 over the launch value).
        let init_at = 0x1df_504d;
        assert_eq!(&image[init_at..init_at + 4], &[0xc5, 0xf8, 0x11, 0x05]);
        let init_disp = i32::from_le_bytes(image[init_at + 4..init_at + 8].try_into().unwrap());
        assert_eq!(
            (init_at as i64 + 8 + i64::from(init_disp)) as usize,
            WORLD_SCALE
        );
    }
}
