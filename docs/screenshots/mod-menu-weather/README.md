# Mod-menu controls

Captured in the title at 1280×720 on 2026-12-15.

Before: weather was a single row in the main mod menu.

![Before](before.png)

After: the Weather submenu offers Default, Random, and named weather. Random mode exposes a 1–24 in-game-hour interval (3 hours initially). Settings apply to the current session. Scripted weather retains priority; Default resumes the title’s schedule.

![Weather submenu](after.png)

The Player submenu groups movement and survival controls. Movement and jump multipliers range from 1× to 10×.

![Player submenu](player.png)

Controller Back from the vehicle spawn list returns to the Vehicle submenu.

![Vehicle submenu with controller hints](vehicle-controller.png)

## Validation

- `cargo build --profile quick -p pengvin --features diagnostics` passed, with the existing unused-field warning in `pengvin-vk`.
- Standard-profile tests: 383 loader tests, 13 core menu tests, and 36 GameInput tests passed; 7 loader tests were explicitly ignored. The loader suite includes weather scheduling and movement integration coverage.
- The optimized quick-profile mod-menu tests passed. The complete quick-profile loader suite failed in `timed_wait_accumulates_partial_ticks_on_the_dispatch_thread` and `a_subscriber_that_panics_leaves_the_whole_group_remembered`; both pass in the standard test profile. The full quick-profile suite is not reported as passing.
- Live keyboard checks covered Default → Random → Sunny → Default and changing the random interval from 3 to 4 hours. Returning to Default restored the title’s schedule without forced, persistent, or frozen weather flags.
- Live movement checks on flat airport pavement measured approximately 1.42 m/s at 1×, 2.74 m/s at 2×, and 13.40 m/s at 10× during steady walking segments. Jump height above the starting position was 0.17 m, 0.34 m, and 1.67 m respectively. Restoring 1× returned a 0.17 m jump. These are functional checks, not performance benchmarks.
- A temporary evdev Xbox-style controller verified Down+Y open/close, D-pad multiplier changes, vehicle spawning, and Back navigation to the Vehicle submenu.
- Controller noclip raised the player about 60 m, moved along the camera direction, changed direction after turning the camera, and landed after release. Vehicle noclip raised a spawned vehicle about 59 m; release restored gravity and the vehicle landed. The title remained responsive throughout.
- The movement integration test checks actor isolation, rising versus falling velocity, preserved metadata and call arguments, restoration across repeated calls, and invalid/overflowing velocity. The hook verifies supported title instructions before installation.

PR #2800 is stacked above #2803 in [GitHub stack #2807](https://github.com/lobomfz/PengVIn/stack/2807). Settings layout is unchanged; #2689 is superseded.

## Hail and open-menu noclip follow-up

Captured at 1280×720 on 2026-12-15 using Gamescope's `--backend headless` with isolated saves. No window or display output was created.

Before: selecting Hail could leave the precipitation modifier unapplied or lose ownership during its asynchronous transition.

![Hail before the correction](hail-before.png)

After: Hail uses rainy weather and the title's `w_mod_misc_hail` precipitation module, installed synchronously and restored after title transitions. White pellets are visible against the vehicle and pavement. The missing `AM_HAIL` weather alias is not used.

![Visible Hail in the headless title](hail-after.png)

Noclip continues moving while the mod menu is open. Keyboard movement and raw controller movement are collected before menu input is consumed; the title does not receive those movement controls.

![Noclip moving with the menu open](noclip-open.png)

Validation:

- `cargo build --profile quick -p pengvin` passed, with the existing `pengvin-vk` unused-field warning.
- The affected standard suites passed: 22 core, 265 input/runtime, and 385 loader tests; 7 loader tests were explicitly ignored. After the live Hail corrections, all 12 weather tests passed in both standard and quick profiles.
- The final headless build rendered Hail after loading. Returning to Default changed the modifier index from 3341 to -1 and resumed the title's weather blend; forced/persistent weather remained -1 and the frozen flag remained 0. Selecting Hail again restored its effect.
- One-second keyboard noclip ascents measured 20.407 m with the menu open and 20.421 m closed. Controller regression coverage checks open-menu movement, retained camera input, consumed movement controls, and suspension/focus gates.
- Scripted weather overrides suppress the Hail request. Disabling Hail clears only its own modifier, leaving a replacement modifier intact.
