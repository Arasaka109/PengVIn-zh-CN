//! A dropdown or menu with more options than fit stays inside the window and scrolls to every option.
mod common;

use std::cell::RefCell;
use std::rc::Rc;

use common::{center_of, popup_items};
use i_slint_core::items::AccessibleRole;
use pengvin_gui::slint::platform::{Key, PointerEventButton, WindowEvent};
use pengvin_gui::slint::{Color, ComponentHandle, LogicalPosition, ModelRc, SharedString, VecModel};
use pengvin_gui::{App, AppWindow, Ink, Locale, Offscreen, Page, ProfileItem, SettingItem, SettingKind};

const MANY: usize = 20;

fn names(prefix: &str) -> ModelRc<SharedString> {
    let all: Vec<SharedString> = (1..=MANY).map(|i| format!("{prefix} {i}").into()).collect();
    ModelRc::new(VecModel::from(all))
}

/// The sizes each menu is opened in: a roomy window, the smallest the launcher asks for, and one a tiling window
/// manager squeezed below that.
const SIZES: [(u32, u32); 3] = [(1280, 860), (1100, 700), (1100, 380)];

/// One window for a test: a thread runs one offscreen platform, so each size resizes it.
fn window() -> (Offscreen, AppWindow) {
    let surface = Offscreen::new(SIZES[0].0, SIZES[0].1).expect("offscreen");
    let ui = AppWindow::new().expect("window");
    // Texts with a value are filled in as the launcher fills them.
    ui.global::<Locale>().on_fill(|text, name, value| pengvin_gui::locale::fill(&text, &name, &value).into());
    ui.global::<Ink>().set_motion(false);
    ui.invoke_skip_intro();
    ui.show().expect("show");
    (surface, ui)
}

/// Resizes the window, with no menu open.
fn resize(surface: &Offscreen, ui: &AppWindow, (width, height): (u32, u32)) {
    surface.advance(std::time::Duration::from_millis(400));
    assert!(popup_items(ui, AccessibleRole::ListItem).is_empty() && popup_items(ui, AccessibleRole::Button).is_empty(), "a menu stayed open");
    surface.resize(width, height);
    surface.frame();
}

fn click(ui: &AppWindow, (x, y): (f32, f32)) {
    let position = LogicalPosition::new(x, y);
    let button = PointerEventButton::Left;
    ui.window().dispatch_event(WindowEvent::PointerMoved { position });
    ui.window().dispatch_event(WindowEvent::PointerPressed { position, button });
    ui.window().dispatch_event(WindowEvent::PointerReleased { position, button });
}

fn key(ui: &AppWindow, text: impl Into<SharedString>) {
    let text = text.into();
    ui.window().dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    ui.window().dispatch_event(WindowEvent::KeyReleased { text });
}

/// The open list, as `(x, y, width, height)` in window coordinates.
fn list(ui: &AppWindow) -> (f32, f32, f32, f32) {
    let lists = popup_items(ui, AccessibleRole::List);
    let (_, x, y, w, h) = lists.into_iter().max_by(|a, b| a.4.total_cmp(&b.4)).expect("an open list");
    (x, y, w, h)
}

/// Scrolls the open list to its end with the wheel and returns where its last option now is, which has to be in
/// the list's own rectangle to be clicked.
fn wheel_to_last(surface: &Offscreen, ui: &AppWindow, role: AccessibleRole, last: &str, area: (f32, f32, f32, f32), over: (f32, f32)) -> (f32, f32) {
    let (_, y, _, h) = area;
    let position = LogicalPosition::new(over.0, over.1);
    ui.window().dispatch_event(WindowEvent::PointerMoved { position });
    for _ in 0..40 {
        ui.window().dispatch_event(WindowEvent::PointerScrolled { position, delta_x: 0.0, delta_y: -120.0 });
    }
    surface.frame();
    let rows = popup_items(ui, role);
    let (_, rx, ry, rw, rh) = rows.iter().find(|row| row.0 == last).cloned().unwrap_or_else(|| panic!("no row {last}"));
    let centre = (rx + rw / 2.0, ry + rh / 2.0);
    assert!(
        ry >= y - 1.0 && ry + rh <= y + h + 1.0,
        "{last} at {centre:?} is still outside {area:?} after scrolling"
    );
    centre
}

fn middle((x, y, w, h): (f32, f32, f32, f32)) -> (f32, f32) {
    (x + w / 2.0, y + h / 2.0)
}

fn inside(window: (u32, u32), (x, y, w, h): (f32, f32, f32, f32)) -> bool {
    x >= 0.0 && y >= 0.0 && x + w <= window.0 as f32 && y + h <= window.1 as f32
}

/// Shows one Settings row with a long dropdown and records what is chosen in it.
fn setting_choice(ui: &AppWindow) -> Rc<RefCell<Vec<(String, i32)>>> {
    let app = ui.global::<App>();
    app.set_settings_section(0);
    app.set_page(Page::Settings);
    let picks = Rc::new(RefCell::new(Vec::new()));
    let seen = picks.clone();
    app.on_choose(move |key, index| seen.borrow_mut().push((key.to_string(), index)));
    picks
}

/// Opens the dropdown on a fresh row, as the backend sends after a pick.
fn open_setting(surface: &Offscreen, ui: &AppWindow) {
    let item = SettingItem {
        key: "audio.device".into(),
        section: "Audio".into(),
        title: "Output".into(),
        kind: SettingKind::Choice,
        choices: names("Choice"),
        chosen: 0,
        shown: "Choice 1".into(),
        ..Default::default()
    };
    ui.global::<App>().set_settings(ModelRc::new(VecModel::from(vec![item])));
    surface.advance(std::time::Duration::from_millis(400));
    surface.frame();
    click(ui, common::combobox_center(ui, "Choice 1"));
    surface.frame();
}

#[test]
fn a_long_dropdown_reaches_its_last_choice_by_wheel_and_by_keys() {
    let (surface, ui) = window();
    let picks = setting_choice(&ui);
    for size in SIZES {
        resize(&surface, &ui, size);
        open_setting(&surface, &ui);
        let area = list(&ui);
        assert!(inside(size, area), "the list at {area:?} runs out of a {size:?} window");
        let last = wheel_to_last(&surface, &ui, AccessibleRole::ListItem, "Choice 20", area, middle(area));
        click(&ui, last);
        surface.advance(std::time::Duration::from_millis(50));
        assert_eq!(picks.take(), [("audio.device".to_string(), 19)], "clicked in a {size:?} window");

        open_setting(&surface, &ui);
        key(&ui, Key::End);
        surface.frame();
        let rows = popup_items(&ui, AccessibleRole::ListItem);
        let (_, _, y, _, h) = rows.iter().find(|row| row.0 == "Choice 20").cloned().expect("the last row");
        let (_, ly, _, lh) = list(&ui);
        assert!(y >= ly - 1.0 && y + h <= ly + lh + 1.0, "End leaves the last row out of view in a {size:?} window");
        for page in [Key::PageUp, Key::Home, Key::PageDown, Key::End, Key::Return] {
            key(&ui, page);
        }
        surface.advance(std::time::Duration::from_millis(50));
        assert_eq!(picks.take(), [("audio.device".to_string(), 19)], "picked by keys in a {size:?} window");
    }
}

#[test]
fn quick_settings_with_many_displays_and_cards_scrolls_to_console_mode() {
    let (surface, ui) = window();
    let app = ui.global::<App>();
    app.set_monitors(names("Display"));
    app.set_gpus(names("GPU"));
    app.set_page(Page::Home);
    let consoles = Rc::new(RefCell::new(Vec::new()));
    let seen = consoles.clone();
    app.on_select_console(move |index| seen.borrow_mut().push(index));
    for size in SIZES {
        resize(&surface, &ui, size);
        click(&ui, center_of(&ui, AccessibleRole::Combobox, "Quick settings"));
        surface.frame();
        // The whole card scrolls; the wheel turns over its first row.
        let whole = (0.0, 0.0, size.0 as f32, size.1 as f32);
        let first = popup_items(&ui, AccessibleRole::ListItem).into_iter().find(|row| row.0 == "Display 1").expect("the first display");
        let series_x = wheel_to_last(&surface, &ui, AccessibleRole::Tab, "Series X", whole, middle((first.1, first.2, first.3, first.4)));
        click(&ui, series_x);
        surface.frame();
        assert_eq!(consoles.take(), [1], "in a {size:?} window");
        key(&ui, Key::Escape);
    }
}

#[test]
fn the_profile_menu_with_many_profiles_keeps_manage_profiles_in_the_window() {
    let (surface, ui) = window();
    let app = ui.global::<App>();
    let profiles: Vec<ProfileItem> = (1..=MANY)
        .map(|i| ProfileItem { name: format!("Profile {i}").into(), colour: Color::from_rgb_u8(200, 80, 80), active: i == 1, overrides: 0 })
        .collect();
    app.set_profiles(ModelRc::new(VecModel::from(profiles)));
    app.set_profile("Profile 1".into());
    app.set_page(Page::Home);
    let chosen = Rc::new(RefCell::new(Vec::new()));
    let seen = chosen.clone();
    app.on_select_profile(move |index| seen.borrow_mut().push(index));
    for size in SIZES {
        resize(&surface, &ui, size);
        click(&ui, center_of(&ui, AccessibleRole::Combobox, "Profile Profile 1"));
        surface.frame();
        let area = list(&ui);
        assert!(inside(size, area), "the list at {area:?} runs out of a {size:?} window");
        let manage = popup_items(&ui, AccessibleRole::Button);
        let (_, x, y, w, h) = manage.iter().find(|b| b.0 == "Manage profiles").cloned().expect("Manage profiles");
        assert!(inside(size, (x, y, w, h)), "Manage profiles at {:?} is out of a {size:?} window", (x, y, w, h));
        let last = wheel_to_last(&surface, &ui, AccessibleRole::ListItem, "Profile 20", area, middle(area));
        click(&ui, last);
        surface.frame();
        assert_eq!(chosen.take(), [19], "in a {size:?} window");
    }
}
