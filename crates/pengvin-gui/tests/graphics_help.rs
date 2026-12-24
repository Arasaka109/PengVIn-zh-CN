mod common;

use std::time::Duration;

use pengvin_gui::slint::platform::{Key, WindowEvent};
use pengvin_gui::slint::{ComponentHandle, LogicalPosition, ModelRc, VecModel};
use pengvin_gui::{
    App, AppWindow, GraphicsChange, GraphicsHelp, GraphicsImpact, Ink, Locale, Offscreen, Optimizer, Page,
    SettingItem, SetupChoice, TrialResult, controller::Action, navigation,
};

const VISUAL: &str = "Sharper reflections on distant surfaces.";
const COST: &str = "Higher resolutions require more GPU time.";

fn window() -> (Offscreen, AppWindow) {
    let surface = Offscreen::new(1100, 700).unwrap();
    let ui = AppWindow::new().unwrap();
    // Texts with a value are filled in as the launcher fills them.
    ui.global::<Locale>().on_fill(|text, name, value| pengvin_gui::locale::fill(&text, &name, &value).into());
    ui.global::<Ink>().set_motion(false);
    ui.global::<GraphicsHelp>()
        .on_lookup(|key| match key.as_str() {
            "graphics.reflection_quality" | "display.upscaler" => GraphicsImpact {
                visual: VISUAL.into(),
                performance: COST.into(),
            },
            _ => GraphicsImpact::default(),
        });
    ui.invoke_skip_intro();
    ui.show().unwrap();
    (surface, ui)
}

// Each line is visible inside the window, outside the row that owns the card.
fn check_card(ui: &AppWindow, owner_y: f32) {
    for line in [VISUAL, COST] {
        let rects = common::text_rects(ui, line);
        let [(x, y, w, h)] = rects[..] else {
            panic!("expected one line for {line}, got {rects:?}")
        };
        assert!(
            x > 0. && y > 0. && x + w < 1100. && y + h < 700.,
            "{rects:?}"
        );
        assert!(
            y > owner_y || y + h < owner_y,
            "{rects:?} covers the row at {owner_y}"
        );
    }
}

#[test]
fn measured_results_leave_room_for_the_target_and_the_first_graphics_change() {
    let (surface, ui) = window();
    let optimizer = ui.global::<Optimizer>();
    optimizer.set_opened(true);
    optimizer.set_reviewing(true);
    optimizer.set_target("120".into());
    optimizer.set_tested(true);
    optimizer.set_adjustment(true);
    optimizer.set_note("Limited video memory".into());
    optimizer.set_results(ModelRc::new(VecModel::from(vec![
        TrialResult {
            name: "Trial".into(),
            ..Default::default()
        },
        TrialResult {
            name: "Baseline".into(),
            ..Default::default()
        },
        TrialResult {
            name: "Verification".into(),
            average: "118.6".into(),
            low: "104.1".into(),
            displayed: "355.8".into(),
            hitches: 17,
            worst: "147 ms".into(),
            vram: "14.8 GiB".into(),
            target: "−1.4 FPS".into(),
            ..Default::default()
        },
    ])));
    optimizer.set_changes(ModelRc::new(VecModel::from(vec![GraphicsChange {
        key: "graphics.reflection_quality".into(),
        label: "Reflections".into(),
        ..Default::default()
    }])));
    surface.frame();
    let (x, y) = common::button_center(&ui, "About Reflections");
    assert!(x > 0. && x < 1100. && y > 0. && y < 700.);
    let mut right = 0.;
    for cell in [
        "Verification",
        "118.6",
        "104.1",
        "355.8",
        "17",
        "14.8 GiB",
        "−1.4 FPS",
    ] {
        let rects = common::text_rects(&ui, cell);
        let [(left, top, width, height)] = rects[..] else {
            panic!("missing or duplicated {cell}: {rects:?}")
        };
        assert!(
            left >= right && top > 0. && top + height < y,
            "{cell} at {rects:?}"
        );
        right = left + width;
    }
    assert!(right <= 1100.);
}

#[test]
fn unavailable_search_rows_still_explain_graphics_on_hover_and_scroll_clears_the_card() {
    let (surface, ui) = window();
    let app = ui.global::<App>();
    app.set_page(Page::Settings);
    app.set_settings_searching(true);
    let mut rows = vec![SettingItem {
        key: "graphics.reflection_quality".into(),
        title: "Reflections".into(),
        unavailable: true,
        ..Default::default()
    }];
    rows.resize(
        12,
        SettingItem {
            key: "audio.device".into(),
            title: "Speaker".into(),
            ..Default::default()
        },
    );
    app.set_settings(ModelRc::new(VecModel::from(rows)));
    surface.frame();
    assert!(common::button_rects(&ui, "About Speaker").is_empty());
    let (x, y) = common::button_center(&ui, "About Reflections");
    let position = LogicalPosition::new(x, y);
    ui.window()
        .dispatch_event(WindowEvent::PointerMoved { position });
    surface.advance(Duration::ZERO);
    surface.advance(Duration::from_millis(300));
    surface.frame();
    check_card(&ui, y);
    ui.window().dispatch_event(WindowEvent::PointerScrolled {
        position,
        delta_x: 0.,
        delta_y: -120.,
    });
    surface.frame();
    assert!(common::text_rects(&ui, COST).is_empty());
}

#[test]
fn optimizer_help_opens_by_keyboard_and_escape_dismisses_only_the_card() {
    let (surface, ui) = window();
    // The launcher already lists the same control behind the modal.
    let app = ui.global::<App>();
    app.set_page(Page::Settings);
    app.set_settings(ModelRc::new(VecModel::from(vec![SettingItem {
        key: "display.upscaler".into(),
        title: "Upscaler".into(),
        ..Default::default()
    }])));
    surface.frame();
    let behind = common::button_center(&ui, "About Upscaler").1;
    let optimizer = ui.global::<Optimizer>();
    optimizer.set_fields(ModelRc::new(VecModel::from(vec![SetupChoice {
        key: "display.upscaler".into(),
        label: "Upscaler".into(),
        ..Default::default()
    }])));
    optimizer.set_opened(true);
    optimizer.on_close(|| panic!("dismissed the optimizer"));
    surface.frame();
    navigation::activate(&ui, "About Upscaler").unwrap();
    surface.frame();
    let anchor = ui.global::<GraphicsHelp>().get_anchor_y();
    assert_ne!(anchor, behind, "activated the row behind the optimizer");
    check_card(&ui, anchor);
    ui.window().dispatch_event(WindowEvent::KeyPressed {
        text: Key::Escape.into(),
    });
    ui.window().dispatch_event(WindowEvent::KeyReleased {
        text: Key::Escape.into(),
    });
    surface.frame();
    assert!(common::text_rects(&ui, VISUAL).is_empty());

    optimizer.set_changes(ModelRc::new(VecModel::from(vec![GraphicsChange {
        key: "graphics.reflection_quality".into(),
        label: "Proposed reflections".into(),
        ..Default::default()
    }])));
    optimizer.set_reviewing(true);
    surface.frame();
    navigation::activate(&ui, "About Proposed reflections").unwrap();
    surface.frame();
    check_card(
        &ui,
        common::button_center(&ui, "About Proposed reflections").1,
    );
    navigation::dispatch(&ui, Action::Cancel);
    surface.frame();
    assert!(common::text_rects(&ui, COST).is_empty());
}
