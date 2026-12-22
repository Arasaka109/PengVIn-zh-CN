//! End-to-end integration test loading the real compiled `mods/example-mod`
//! `.so` cdylib through `pengvin_runtime::mods` (`packages::discover` -> `dlopen` ->
//! `dlsym("pengvin_mod_entry")` -> `ModRuntime`).
//!
//! Build the example cdylib first:
//! ```sh
//! cargo build --manifest-path mods/example-mod/Cargo.toml
//! cargo test -p pengvin-runtime --test native_mod_cdylib -- --ignored
//! ```

use std::path::{Path, PathBuf};
use pengvin_gpu::hud::ModCanvas;
use pengvin_runtime::mods::{HostServices, load_offline, save_enabled_override};
use pengvin_mod::input::{VK_CONTROL, VK_F7, VK_F8, VK_F9, VK_F11, VK_RETURN};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("pengvin-runtime resides under <repo>/crates/pengvin-runtime")
        .to_path_buf()
}

fn find_built_so(mod_dir: &Path, filename: &str) -> PathBuf {
    let debug = mod_dir.join("target/debug").join(filename);
    if debug.is_file() {
        return debug;
    }
    let release = mod_dir.join("target/release").join(filename);
    assert!(
        release.is_file(),
        "prebuilt {filename} not found at {} or {}; run cargo build --manifest-path {}/Cargo.toml",
        debug.display(),
        release.display(),
        mod_dir.display(),
    );
    release
}

/// `example-mod`'s status badge in the top-left corner: its green pixels.
fn shows_badge(frame: &pengvin_gpu::hud::ModFrame) -> bool {
    if frame.origin.0 > 40 || frame.origin.1 > 40 {
        return false;
    }
    let rows = frame.pixels.chunks(frame.size.0 as usize).take(75);
    rows.flatten().any(|&[r, g, b, a]| g > 215 && r < 120 && b > 120 && b < 160 && a == 255)
}

#[test]
#[ignore = "requires prebuilt mods/phone-app cdylib"]
fn the_phone_app_example_has_its_app_while_it_runs() {
    let source = repo_root().join("mods/phone-app");
    let mods = tempfile::tempdir().unwrap();
    let package = mods.path().join("phone-app");
    std::fs::create_dir_all(&package).unwrap();
    std::fs::copy(source.join("mod.toml"), package.join("mod.toml")).unwrap();
    let library = find_built_so(&source, "libphone_app.so");
    std::fs::copy(library, package.join("libphone_app.so")).unwrap();
    save_enabled_override(mods.path(), "phone-app", true).unwrap();
    // SAFETY: `mods` contains only the freshly built `phone-app` ABI v1 cdylib.
    let runtime = unsafe { load_offline(mods.path(), HostServices::noop()) }.unwrap();
    assert_eq!(runtime.active_mod_ids(), ["phone-app"]);
    let there = || pengvin_runtime::phone::app_of("phone-app/list").is_some();
    assert!(there());
    runtime.shutdown();
    assert!(!there());
}

#[test]
#[ignore = "requires prebuilt mods/example-mod cdylib"]
fn loads_real_example_mod_cdylib_end_to_end() {
    let root = repo_root();
    let example_src = root.join("mods/example-mod");

    let example_so = find_built_so(&example_src, "libexample_mod.so");

    let mods_dir = tempfile::tempdir().unwrap();

    // Stage `example-mod` package.
    let ex_pkg = mods_dir.path().join("example-mod");
    std::fs::create_dir_all(&ex_pkg).unwrap();
    std::fs::copy(example_src.join("mod.toml"), ex_pkg.join("mod.toml")).unwrap();
    std::fs::copy(&example_so, ex_pkg.join("libexample_mod.so")).unwrap();

    // Mods start disabled by default until enabled in `.pengvin/state.toml`.
    // SAFETY: `mods_dir` contains only the freshly built `example-mod` ABI v1 cdylib.
    let disabled_runtime = unsafe { load_offline(mods_dir.path(), HostServices::noop()) }.unwrap();
    assert!(
        disabled_runtime.active_mod_ids().is_empty(),
        "example-mod must start disabled by default"
    );
    drop(disabled_runtime);

    // Enable `example-mod` just as the Launcher Mods page does.
    save_enabled_override(mods_dir.path(), "example-mod", true).unwrap();

    // SAFETY: `mods_dir` contains only the freshly built `example-mod` ABI v1 cdylib.
    let runtime = unsafe { load_offline(mods_dir.path(), HostServices::noop()) }.unwrap();
    assert_eq!(
        runtime.active_mod_ids(),
        vec!["example-mod".to_owned()],
        "compiled .so package must load via pengvin_mod_entry once enabled"
    );
    assert!(runtime.has_overlay());

    // Tick frames and verify `example-mod` renders its status badge.
    runtime.tick(1, false);
    runtime.tick(2, true);
    let mut canvas = ModCanvas::default();
    let mut badge = || {
        let frame = canvas.render((1920, 1080), |s| runtime.overlay(s))?;
        shows_badge(&frame).then_some(())
    };
    assert!(badge().is_some());

    // The same frame as a present paints it, on the card: the same pixels, so the same badge.
    let ctx = pengvin_gpu::vk::VkContext::global().expect("a Vulkan device");
    let mut painter = pengvin_gpu::hud::CardPainter::new(ctx).expect("the card paints the overlay exactly");
    let mut card_canvas = ModCanvas::default();
    let list = card_canvas.collect((1920, 1080), |s| runtime.overlay(s));
    let card = painter.paint(&list).unwrap().expect("the card paints a panel");
    assert!(shows_badge(&card), "the card's panel shows the badge");
    assert!(card.pixels == list.rasterize().unwrap().pixels, "the card paints the CPU's pixels");

    // Press Ctrl+F7 -> triggers `toggle_hud`, hides badge, pushes toast, persists config.
    runtime.keys(&[VK_CONTROL, VK_F7]);
    runtime.keys(&[]);
    runtime.tick(3, true);
    assert!(badge().is_none());
    assert!(
        runtime.has_active_toasts(),
        "Ctrl+F7 action must trigger a host toast"
    );
    let saved = std::fs::read_to_string(
        mods_dir
            .path()
            .join(".pengvin/config/example-mod.toml"),
    )
    .unwrap();
    assert!(
        saved.contains("enabled = false"),
        "hotkey toggle must persist enabled = false, got:\n{saved}"
    );

    // Use the native Settings bridge to re-enable `enabled`, trigger `ping`, and test hotkey capture.
    let sections = runtime.settings_sections();
    let example_section = sections
        .iter()
        .find(|s| s.mod_id == "example-mod")
        .expect("example-mod must appear in settings_sections");
    let enabled_cfg = example_section
        .configs
        .iter()
        .find(|c| c.key == "enabled")
        .expect("example-mod must expose `enabled` config")
        .id;
    let ping_cfg = example_section
        .configs
        .iter()
        .find(|c| c.key == "ping")
        .expect("example-mod must expose `ping` button")
        .id;
    let toggle_action = example_section
        .hotkeys
        .iter()
        .find(|h| h.action_id == "toggle_hud")
        .expect("example-mod must expose `toggle_hud` hotkey")
        .id;

    assert!(runtime.set_config_bool(enabled_cfg, true));
    assert!(runtime.trigger_config_button(ping_cfg));

    // Rebind `toggle_hud` to F8 via live hotkey capture, then reset back to default.
    assert!(runtime.start_hotkey_capture(toggle_action));
    assert!(runtime.hotkey_capture_active());
    assert_eq!(runtime.capturing_hotkey(), Some(toggle_action));
    runtime.keys(&[VK_F8]);
    assert!(!runtime.hotkey_capture_active());
    assert!(runtime.take_settings_dirty());
    assert!(runtime.captures(VK_F8));
    runtime.keys(&[]);
    assert!(!runtime.captures(VK_F8));
    let updated_sections = runtime.settings_sections();
    let updated_ex = updated_sections
        .iter()
        .find(|s| s.mod_id == "example-mod")
        .unwrap();
    assert_eq!(updated_ex.hotkeys[0].key_display, "F8");
    assert!(runtime.reset_action_hotkey(toggle_action));
    let reset_sections = runtime.settings_sections();
    let reset_ex = reset_sections
        .iter()
        .find(|s| s.mod_id == "example-mod")
        .unwrap();
    assert_eq!(reset_ex.hotkeys[0].key_display, "Ctrl+F7");

    runtime.tick(4, true);
    assert!(badge().is_some());

    runtime.shutdown();

    let ex_log = std::fs::read_to_string(
        mods_dir
            .path()
            .join(".pengvin/logs/example-mod.log"),
    )
    .unwrap();
    assert!(ex_log.contains("example-mod initialized"), "log:\n{ex_log}");
    assert!(ex_log.contains("player ready at frame 2"), "log:\n{ex_log}");
    assert!(ex_log.contains("example-mod shutting down"), "log:\n{ex_log}");
}

#[test]
#[ignore = "requires prebuilt mods/cheat-menu and mods/villain-wear cdylibs"]
fn loads_cheat_menu_and_villain_wear_cdylibs_end_to_end() {
    let root = repo_root();
    let cheat_src = root.join("mods/cheat-menu");
    let wear_src = root.join("mods/villain-wear");

    let cheat_so = find_built_so(&cheat_src, "libcheat_menu.so");
    let wear_so = find_built_so(&wear_src, "libvillain_wear.so");

    let mods_dir = tempfile::tempdir().unwrap();

    // Stage both `cheat-menu` and `villain-wear` packages.
    for (id, src, so, lib_name) in [
        ("cheat-menu", &cheat_src, &cheat_so, "libcheat_menu.so"),
        ("villain-wear", &wear_src, &wear_so, "libvillain_wear.so"),
    ] {
        let pkg = mods_dir.path().join(id);
        std::fs::create_dir_all(&pkg).unwrap();
        std::fs::copy(src.join("mod.toml"), pkg.join("mod.toml")).unwrap();
        std::fs::copy(so, pkg.join(lib_name)).unwrap();
    }

    // Both mods must start disabled by default until enabled via `.pengvin/state.toml`.
    // SAFETY: `mods_dir` contains only the freshly built ABI v1.1 cdylibs.
    let disabled_runtime = unsafe { load_offline(mods_dir.path(), HostServices::noop()) }.unwrap();
    assert!(
        disabled_runtime.active_mod_ids().is_empty(),
        "cheat-menu and villain-wear must start disabled by default"
    );
    drop(disabled_runtime);

    // Enable both mods just as the Launcher Mods tab does.
    save_enabled_override(mods_dir.path(), "cheat-menu", true).unwrap();
    save_enabled_override(mods_dir.path(), "villain-wear", true).unwrap();

    // SAFETY: `mods_dir` contains only the freshly built ABI v1.1 cdylibs.
    let runtime = unsafe { load_offline(mods_dir.path(), HostServices::noop()) }.unwrap();
    let active = runtime.active_mod_ids();
    assert!(
        active.iter().any(|id| id == "cheat-menu"),
        "cheat-menu must load once enabled, active={active:?}"
    );
    assert!(
        active.iter().any(|id| id == "villain-wear"),
        "villain-wear must load once enabled, active={active:?}"
    );
    assert!(runtime.has_overlay(), "cheat-menu provides an overlay callback");

    // Verify Villain Wear registers all 7 hotkeys and live capture rebinds `toggle_studio`.
    let sections = runtime.settings_sections();
    let wear_section = sections
        .iter()
        .find(|s| s.mod_id == "villain-wear")
        .expect("villain-wear must appear in settings_sections");
    let expected_hotkeys = [
        "toggle_studio",
        "anim_wheel",
        "section_cam",
        "compare_look",
        "cycle_focus",
        "save_look",
        "wear_look",
    ];
    let got_hotkeys: Vec<&str> = wear_section
        .hotkeys
        .iter()
        .map(|h| h.action_id.as_str())
        .collect();
    assert_eq!(
        got_hotkeys, expected_hotkeys,
        "villain-wear must register all 7 hotkeys in order"
    );
    let toggle_studio = wear_section
        .hotkeys
        .iter()
        .find(|h| h.action_id == "toggle_studio")
        .unwrap();
    assert_eq!(toggle_studio.key_display, "F5");
    assert!(runtime.start_hotkey_capture(toggle_studio.id));
    assert!(runtime.hotkey_capture_active());
    runtime.keys(&[VK_F9]);
    assert!(!runtime.hotkey_capture_active());
    assert!(runtime.take_settings_dirty());
    runtime.keys(&[]);
    let updated_wear = runtime
        .settings_sections()
        .into_iter()
        .find(|s| s.mod_id == "villain-wear")
        .unwrap();
    let rebound = updated_wear
        .hotkeys
        .iter()
        .find(|h| h.action_id == "toggle_studio")
        .unwrap();
    assert_eq!(rebound.key_display, "F9");
    assert!(runtime.reset_action_hotkey(toggle_studio.id));
    let reset_wear = runtime
        .settings_sections()
        .into_iter()
        .find(|s| s.mod_id == "villain-wear")
        .unwrap();
    assert_eq!(
        reset_wear
            .hotkeys
            .iter()
            .find(|h| h.action_id == "toggle_studio")
            .unwrap()
            .key_display,
        "F5"
    );

    // Verify Cheat Menu starts closed: no overlay draw, VK_RETURN not captured.
    let mut canvas = ModCanvas::default();
    let mut menu_visible = || {
        canvas.render((1920, 1080), |s| runtime.overlay(s)).is_some_and(|frame| {
            frame.origin.0 < 200 && frame.pixels.chunks(frame.size.0 as usize)
                .skip(540u32.saturating_sub(frame.origin.1) as usize)
                .take(32).filter(|row| row.iter().take(600).filter(|p| p[3] > 180).count() >= 280)
                .count() >= 30
        })
    };
    assert!(!menu_visible());
    runtime.keys(&[VK_RETURN]);
    assert!(
        !runtime.captures(VK_RETURN),
        "VK_RETURN must not be captured while cheat-menu is closed"
    );
    runtime.keys(&[]);

    // Toggle Cheat Menu open via F11: captures VK_RETURN and renders its overlay canvas.
    runtime.keys(&[VK_F11]);
    runtime.keys(&[]);
    runtime.keys(&[VK_RETURN]);
    assert!(
        runtime.captures(VK_RETURN),
        "cheat-menu must consume VK_RETURN while open"
    );
    runtime.keys(&[]);
    assert!(menu_visible());

    // Toggle Cheat Menu closed via F11: stops capturing VK_RETURN and draws nothing.
    runtime.keys(&[VK_F11]);
    runtime.keys(&[]);
    runtime.keys(&[VK_RETURN]);
    assert!(
        !runtime.captures(VK_RETURN),
        "VK_RETURN must be released once cheat-menu closes"
    );
    runtime.keys(&[]);
    assert!(!menu_visible());

    runtime.shutdown();
}
