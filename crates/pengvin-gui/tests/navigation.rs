use pengvin_gui::controller::{Action, Direction};
use pengvin_gui::navigation::dispatch;
use pengvin_gui::slint::platform::{Key, PointerEventButton, WindowEvent};
use pengvin_gui::slint::{ComponentHandle, LogicalPosition, ModelRc, SharedString, VecModel};
use pengvin_gui::{
    App, AppWindow, BindingRow, ControllerFamily, Ink, Nav, Offscreen, Page, PreviousBuild,
};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

const DOWN: Action = Action::Move(Direction::Down);
const RIGHT: Action = Action::Move(Direction::Right);

fn launcher(page: Page) -> (Offscreen, AppWindow) {
    let surface = Offscreen::new(1100, 700).unwrap();
    let ui = AppWindow::new().unwrap();
    ui.global::<Ink>().set_motion(false);
    ui.invoke_skip_intro();
    ui.global::<App>().set_ready(true);
    ui.global::<App>().set_page(page);
    let weak = ui.as_weak();
    ui.global::<App>()
        .on_navigate(move |page| weak.unwrap().global::<App>().set_page(page));
    ui.show().unwrap();
    surface.frame();
    (surface, ui)
}

fn press(surface: &Offscreen, ui: &AppWindow, actions: &[Action]) {
    for action in actions {
        dispatch(ui, *action);
        surface.frame();
    }
}

fn key(surface: &Offscreen, ui: &AppWindow, key: impl Into<SharedString>) {
    let text = key.into();
    ui.window()
        .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    ui.window()
        .dispatch_event(WindowEvent::KeyReleased { text });
    surface.frame();
}

fn plays(ui: &AppWindow) -> Rc<Cell<u32>> {
    let played = Rc::new(Cell::new(0));
    let count = played.clone();
    ui.global::<App>()
        .on_play(move || count.set(count.get() + 1));
    played
}

fn strings(values: &[&str]) -> ModelRc<SharedString> {
    ModelRc::new(VecModel::from(
        values
            .iter()
            .map(|value| SharedString::from(*value))
            .collect::<Vec<_>>(),
    ))
}

#[test]
fn the_first_press_only_shows_focus_and_the_next_one_activates() {
    let (surface, ui) = launcher(Page::Home);
    let played = plays(&ui);

    press(&surface, &ui, &[Action::Activate]);
    let after_first = played.get();
    press(&surface, &ui, &[Action::Activate]);

    assert_eq!((after_first, played.get()), (0, 1));
}

#[test]
fn a_control_that_is_off_takes_no_activation() {
    let (surface, ui) = launcher(Page::Home);
    ui.global::<App>().set_ready(false);
    let played = plays(&ui);

    press(&surface, &ui, &[Action::Activate, Action::Activate]);

    assert_eq!(played.get(), 0);
}

#[test]
fn shoulders_step_through_the_tabs_and_stop_at_both_ends() {
    let (surface, ui) = launcher(Page::Home);
    let steps = [
        (Action::PreviousTab, Page::Home),
        (Action::NextTab, Page::Settings),
        (Action::NextTab, Page::Benchmark),
        (Action::NextTab, Page::Benchmark),
        (Action::Cancel, Page::Benchmark),
        (Action::PreviousTab, Page::Settings),
        (Action::PreviousTab, Page::Home),
    ];
    for (step, (action, page)) in steps.into_iter().enumerate() {
        press(&surface, &ui, &[action]);
        assert_eq!(ui.global::<App>().get_page(), page, "step {step}");
    }
}

#[test]
fn a_page_opened_with_the_mouse_leaves_the_keyboard_focus_alone() {
    let (surface, ui) = launcher(Page::Settings);
    let played = plays(&ui);
    let position = LogicalPosition::new(182.0, 32.0);
    let button = PointerEventButton::Left;

    ui.window()
        .dispatch_event(WindowEvent::PointerMoved { position });
    ui.window()
        .dispatch_event(WindowEvent::PointerPressed { position, button });
    ui.window()
        .dispatch_event(WindowEvent::PointerReleased { position, button });
    surface.frame();
    key(&surface, &ui, Key::Return);

    assert_eq!(ui.global::<App>().get_page(), Page::Home);
    assert_eq!(played.get(), 0);
}

#[test]
fn a_popup_keeps_the_focus_until_it_closes_and_hands_it_back() {
    let (surface, ui) = launcher(Page::Home);
    ui.global::<App>().set_gpus(strings(&["First", "Second"]));
    let picked = Rc::new(RefCell::new(Vec::new()));
    let seen = picked.clone();
    ui.global::<App>()
        .on_select_gpu(move |index| seen.borrow_mut().push(index));
    surface.frame();

    press(&surface, &ui, &[Action::Activate, RIGHT, Action::Activate]);
    press(
        &surface,
        &ui,
        &[DOWN, RIGHT, Action::NextTab, Action::Activate],
    );
    press(&surface, &ui, &[Action::Activate, Action::Cancel, RIGHT]);
    press(&surface, &ui, &[Action::Activate]);

    assert_eq!(*picked.borrow(), [1]);
    assert_eq!(ui.global::<App>().get_page(), Page::Settings);
}

fn bindings(rows: i32) -> (Offscreen, AppWindow) {
    let (surface, ui) = launcher(Page::Bindings);
    ui.global::<App>().set_keys(strings(&["A", "B", "C"]));
    ui.global::<App>()
        .set_binding_rows(ModelRc::new(VecModel::from(
            (0..rows)
                .map(|index| BindingRow {
                    index,
                    action: format!("Action {index}").into(),
                    key: "A".into(),
                    choice: 0,
                    ..Default::default()
                })
                .collect::<Vec<_>>(),
        )));
    surface.frame();
    (surface, ui)
}

#[test]
fn the_dpad_reaches_list_rows_below_the_viewport() {
    let (surface, ui) = bindings(40);
    let captured = Rc::new(RefCell::new(Vec::new()));
    let seen = captured.clone();
    ui.global::<App>()
        .on_capture_binding(move |row, key| seen.borrow_mut().push((row, key.to_string())));

    press(&surface, &ui, &[Action::Activate, DOWN]);
    press(&surface, &ui, &[DOWN; 31]);
    press(&surface, &ui, &[RIGHT, Action::Activate]);
    key(&surface, &ui, "x");

    assert_eq!(*captured.borrow(), [(30, "x".to_string())]);
}

#[test]
fn a_select_opens_and_changes_its_value_from_the_controller() {
    let (surface, ui) = bindings(4);
    let rebound = Rc::new(RefCell::new(Vec::new()));
    let seen = rebound.clone();
    ui.global::<App>()
        .on_rebind(move |row, choice| seen.borrow_mut().push((row, choice)));

    press(&surface, &ui, &[Action::Activate, DOWN, DOWN, DOWN]);
    press(&surface, &ui, &[Action::Activate, DOWN, Action::Cancel]);
    press(&surface, &ui, &[DOWN]);
    press(&surface, &ui, &[Action::Activate, DOWN, Action::Activate]);

    assert_eq!(*rebound.borrow(), [(1, 1), (2, 1)]);
}

#[test]
fn a_previous_build_is_restored_only_after_it_is_confirmed() {
    let (surface, ui) = launcher(Page::Updates);
    let app = ui.global::<App>();
    app.set_has_install(true);
    app.set_previous_builds(ModelRc::new(VecModel::from(
        (0..12)
            .map(|index| PreviousBuild {
                id: format!("build-{index}").into(),
                short: format!("build-{index}").into(),
                ..Default::default()
            })
            .collect::<Vec<_>>(),
    )));
    let restored = Rc::new(RefCell::new(Vec::new()));
    let seen = restored.clone();
    app.on_restore_build(move |index| seen.borrow_mut().push(index));
    surface.frame();

    press(&surface, &ui, &[Action::Activate]);
    press(&surface, &ui, &[DOWN; 12]);
    press(&surface, &ui, &[Action::Activate]);
    let after_selecting = restored.borrow().clone();
    press(&surface, &ui, &[RIGHT, Action::Activate]);

    assert_eq!(after_selecting, []);
    assert_eq!(*restored.borrow(), [8]);
}

#[test]
fn shoulder_hints_show_only_while_a_connected_controller_is_in_use() {
    let (surface, ui) = launcher(Page::Home);
    let nav = ui.global::<Nav>();
    let ink = ui.global::<Ink>();
    let plain = surface.frame();

    nav.set_controller_family(ControllerFamily::Xbox);
    let connected_but_idle = surface.frame();
    ink.set_controller_active(true);
    let in_use = surface.frame();
    nav.set_controller_family(ControllerFamily::Disconnected);
    let unplugged = surface.frame();

    assert!(connected_but_idle == plain);
    assert!(in_use != plain);
    assert!(unplugged == plain);
}

#[test]
fn shoulder_hints_are_named_after_the_controller_family() {
    let (_surface, ui) = launcher(Page::Home);
    let nav = ui.global::<Nav>();
    for (family, left, right) in [
        (ControllerFamily::Xbox, "LB", "RB"),
        (ControllerFamily::PlayStation, "L1", "R1"),
        (ControllerFamily::Nintendo, "L", "R"),
    ] {
        nav.set_controller_family(family);
        assert_eq!(
            (
                nav.get_left_shoulder().as_str(),
                nav.get_right_shoulder().as_str()
            ),
            (left, right),
            "{family:?}"
        );
    }
}
